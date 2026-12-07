use std::sync::atomic::{AtomicU64,Ordering};

// Bounded block notifications. Producers (including the write fault path)
// never allocate, acquire a mutex, or scan unrelated memory.
pub(crate) const WORDS:usize=64;
pub(crate) const CAPACITY:usize=WORDS*64;
pub(crate) struct DirtyBlocks {
    words:[AtomicU64;WORDS],
}
impl DirtyBlocks {
    pub(crate) const fn new()->Self{Self{words:[const{AtomicU64::new(0)};WORDS]}}
    pub(crate) fn mark(&self,first:usize,end:usize){
        let end=end.min(CAPACITY);
        if first>=end{return;}
        let mut at=first;
        while at<end{
            let bit=at%64;
            let n=(64-bit).min(end-at);
            let mask=if n==64{u64::MAX}else{((1u64<<n)-1)<<bit};
            self.words[at/64].fetch_or(mask,Ordering::Release);
            at+=n;
        }
    }
    pub(crate) fn drain(&self,limit:usize)->Vec<(usize,usize)>{
        let limit=limit.min(CAPACITY);
        let mut out:Vec<(usize,usize)>=Vec::new();
        for (w,cell) in self.words.iter().take(limit.div_ceil(64)).enumerate(){
            if cell.load(Ordering::Acquire)==0{continue;}
            let mut bits=cell.swap(0,Ordering::AcqRel);
            while bits!=0 {
                let b=bits.trailing_zeros() as usize;
                bits&=bits-1;
                let index=w*64+b;
                if index>=limit{continue;}
                if let Some((_,last))=out.last_mut().filter(|(_,last)|*last==index){
                    *last+=1;
                }else{out.push((index,index+1));}
            }
        }
        out
    }
}
pub(crate) fn relative_range(base:usize,len:usize,at:usize,n:usize,block:usize)->Option<(usize,usize)>{
    if len==0 || n==0 || block==0{return None;}
    let first=at.max(base);
    let end=at.saturating_add(n).min(base.saturating_add(len));
    (first<end).then(||((first-base)/block,(end-base).div_ceil(block)))
}
// A section view has an alternate writable mapping; private heap memory does
// not. Do not choose the private backing when verified descriptor hooks need
// the former. Keep the original twin path otherwise.
pub(crate) fn use_private_heap(hooks_verified:bool)->bool{!hooks_verified}

// Deferred descriptor slots: an update renews the same logical work item.
// An earlier pending deadline already consumes the most recent record;
// preserving that deadline maintains the visibility of the old grace path.
#[derive(Default)]
pub(crate) struct SlotDeadlines {
    by_slot:std::collections::HashMap<u32,u64>,
    by_due:std::collections::BTreeMap<u64,std::collections::BTreeSet<u32>>,
}
impl SlotDeadlines {
    pub(crate) fn schedule(&mut self,frame:u64,grace:u64,slots:impl IntoIterator<Item=u32>){
        let due=frame.saturating_add(grace);
        for slot in slots{
            if let Some(&old)=self.by_slot.get(&slot){
                if old<=due{continue;}
                if let Some(bucket)=self.by_due.get_mut(&old){
                    bucket.remove(&slot);
                    if bucket.is_empty(){self.by_due.remove(&old);}
                }
            }
            self.by_slot.insert(slot,due);
            self.by_due.entry(due).or_default().insert(slot);
        }
    }
    pub(crate) fn take(&mut self,frame:u64)->Vec<u32>{
        let mut result=Vec::new();
        while self.by_due.first_key_value().is_some_and(|(&due,_)|due<=frame){
            let (_,slots)=self.by_due.pop_first().unwrap();
            for slot in slots{
                self.by_slot.remove(&slot);
                result.push(slot);
            }
        }
        result.sort_unstable();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn sparse_guard_notifications_coalesce_and_drain_once(){
        let q=DirtyBlocks::new();
        q.mark(1,3);q.mark(2,4);q.mark(63,66);q.mark(1024,1025);
        assert_eq!(q.drain(1100),vec![(1,4),(63,66),(1024,1025)]);
        assert!(q.drain(1100).is_empty());
        q.mark(2,3);assert_eq!(q.drain(1100),vec![(2,3)]);
    }
    #[test]fn concurrent_producers_do_not_lose_blocks(){
        let q=DirtyBlocks::new();
        std::thread::scope(|s|{for k in 0..16{
            let q=&q;s.spawn(move||{for _ in 0..1000{q.mark(k*64,k*64+64);}});
        }});
        assert_eq!(q.drain(CAPACITY),vec![(0,1024)]);
    }
    #[test]fn only_intersecting_heap_blocks_are_marked(){
        assert_eq!(relative_range(65536,131072,65535,2,65536),Some((0,1)));
        assert_eq!(relative_range(65536,131072,131071,2,65536),Some((0,2)));
        assert_eq!(relative_range(65536,131072,0,65536,65536),None);
        assert_eq!(relative_range(65536,131072,196608,1,65536),None);
        assert_eq!(relative_range(65536,131072,65536,0,65536),None);
    }
    #[test]fn descriptor_deadlines_coalesce_and_preserve_first_visibility(){
        let mut q=SlotDeadlines::default();
        q.schedule(5,4,[1,2,2,3]);
        for frame in 6..9{q.schedule(frame,4,[2,2,3]);}
        assert_eq!(q.by_slot.len(),3);
        assert!(q.take(8).is_empty());
        assert_eq!(q.take(9),vec![1,2,3]);
        assert!(q.take(13).is_empty());
        q.schedule(9,4,[2]);assert_eq!(q.take(13),vec![2]);
    }
    #[test]fn out_of_order_descriptor_notifications_retain_earliest_deadline(){
        let mut q=SlotDeadlines::default();
        q.schedule(100,4,[1,9]);q.schedule(7,4,[1,2]);
        assert_eq!(q.take(11),vec![1,2]);
        assert_eq!(q.take(104),vec![9]);
        assert!(q.by_due.is_empty()&&q.by_slot.is_empty());
    }
    #[test]fn verified_hooks_select_aliasable_backing(){
        assert!(!use_private_heap(true));assert!(use_private_heap(false));
    }
}
