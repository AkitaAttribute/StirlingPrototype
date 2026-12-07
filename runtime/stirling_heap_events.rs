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
    #[test]fn verified_hooks_select_aliasable_backing(){
        assert!(!use_private_heap(true));assert!(use_private_heap(false));
    }
}
