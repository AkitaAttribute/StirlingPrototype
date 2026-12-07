//! Exact next-fit free-interval directory for the live shader-visible heap.
use std::collections::BTreeMap;
pub(crate) struct FreeSlots { len:u32, spans:BTreeMap<u32,u32> }
impl FreeSlots {
    pub(crate) fn new(len:u32)->Self {
        let mut spans=BTreeMap::new();if len!=0 {spans.insert(0,len);}
        Self{len,spans}
    }
    fn find(&self,lo:u32,hi:u32,n:u32)->Option<u32>{
        if hi.saturating_sub(lo)<n{return None;}
        if let Some((&a,&b))=self.spans.range(..=lo).next_back(){
            let start=a.max(lo);
            if b.min(hi).saturating_sub(start)>=n{return Some(start);}
        }
        self.spans.range(lo..hi).find_map(|(&a,&b)|(b.min(hi).saturating_sub(a)>=n).then_some(a))
    }
    pub(crate) fn allocate(&mut self,cursor:u32,n:u32)->Option<u32>{
        if n==0||n>self.len{return None;}
        let first=self.find(cursor,self.len,n).or_else(||self.find(0,cursor.saturating_add(n-1).min(self.len),n))?;
        let (&a,&b)=self.spans.range(..=first).next_back()?;
        let end=first+n;
        debug_assert!(a<=first&&end<=b);
        self.spans.remove(&a);
        if a<first{self.spans.insert(a,first);}
        if end<b{self.spans.insert(end,b);}
        Some(first)
    }
    pub(crate) fn release(&mut self,at:u32,n:u32)->u32{
        let end=at.saturating_add(n).min(self.len);
        if at>=end{return 0;}
        let(mut lo,mut hi)=(at,end);
        let mut already=0;
        if let Some((&a,&b))=self.spans.range(..=at).next_back(){
            if b>=at {
                already+=b.min(end).saturating_sub(at);
                lo=a;hi=hi.max(b);self.spans.remove(&a);
            }
        }
        while let Some((&a,&b))=self.spans.range(lo..).next(){
            if a>hi{break;}
            already+=b.min(end).saturating_sub(a.max(at));
            hi=hi.max(b);self.spans.remove(&a);
        }
        self.spans.insert(lo,hi);
        end-at-already
    }
}
/// Keep slab fast-path only while the heap has ample free space.
pub(crate) fn prefer_slab(free:u32,capacity:u32,n:u32)->bool{
    n<32 && free>=capacity/3 && free>=32
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn next_fit_and_duplicate_release_match_reference(){
        for len in [0,1,31,64,65,257,2048,262144]{
            let mut m=FreeSlots::new(len);
            let mut taken=vec![false;len as usize];let mut cursor=0u32;
            let mut seed=71u64;
            for _ in 0..4000{
                seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let n=((seed>>32)%96)as u32;
                if seed&3!=0{
                    let want=if n==0||n>len{None}else{
                        (cursor..len).chain(0..cursor).find(|&a|a.saturating_add(n)<=len&&taken[a as usize..(a+n)as usize].iter().all(|&x|!x))
                    };
                    let got=m.allocate(cursor,n);
                    assert_eq!(got,want,"len={len} cursor={cursor} n={n}");
                    if let Some(a)=got{taken[a as usize..(a+n)as usize].fill(true);cursor=(a+n)%len;}
                }else{
                    let a=((seed>>16)%u64::from(len.max(1)))as u32;
                    let end=a.saturating_add(n).min(len);
                    let mut expected=0;
                    for b in &mut taken[a as usize..end as usize]{expected+=u32::from(*b);*b=false;}
                    assert_eq!(m.release(a,n),expected);
                }
            }
        }
    }
    #[test]fn descriptor_pressure_never_reserves_unused_slab(){
        assert!(prefer_slab(200000,262144,4));
        assert!(!prefer_slab(40000,262144,4));
        assert!(!prefer_slab(200000,262144,42));
    }
}

/// Submission-ordered fence queue; no retire on a removed device.
pub(crate) struct FenceRetire<T>{items:std::collections::VecDeque<(u64,T)>}
impl<T> FenceRetire<T>{
    pub(crate) const fn new()->Self{Self{items:std::collections::VecDeque::new()}}
    pub(crate) fn push(&mut self,fence:u64,item:T){
        debug_assert!(self.items.back().is_none_or(|(f,_)|*f<=fence));
        self.items.push_back((fence,item));
    }
    pub(crate) fn first(&self)->Option<u64>{self.items.front().map(|(f,_)|*f)}
    pub(crate) fn completed(&mut self,fence:u64)->Vec<T>{
        if fence==u64::MAX{return Vec::new();}
        let mut out=Vec::new();
        while self.first().is_some_and(|f|f<=fence){
            out.push(self.items.pop_front().unwrap().1);
        }
        out
    }
}
#[cfg(test)]
#[test]fn descriptor_leases_retire_only_after_native_fence(){
    let mut q=FenceRetire::new();q.push(11,1);q.push(11,2);q.push(15,3);
    assert_eq!(q.completed(10),Vec::<i32>::new());assert_eq!(q.completed(u64::MAX),Vec::<i32>::new());
    assert_eq!(q.completed(11),vec![1,2]);assert_eq!(q.first(),Some(15));
    assert_eq!(q.completed(14),Vec::<i32>::new());assert_eq!(q.completed(15),vec![3]);assert_eq!(q.first(),None);
}
