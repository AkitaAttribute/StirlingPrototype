//! Size-indexed coalescing free-interval directory for the live shader-visible heap.
use std::collections::{BTreeMap,BTreeSet};
pub(crate) struct FreeSlots { len:u32, spans:BTreeMap<u32,u32>, sizes:BTreeSet<(u32,u32)> }
impl FreeSlots {
    pub(crate) fn new(len:u32)->Self {
        let mut out=Self{len,spans:BTreeMap::new(),sizes:BTreeSet::new()};
        out.add(0,len);out
    }
    fn add(&mut self,a:u32,b:u32){
        if a<b {
            assert!(self.spans.insert(a,b).is_none());
            assert!(self.sizes.insert((b-a,a)));
        }
    }
    fn remove(&mut self,a:u32,b:u32){
        assert_eq!(self.spans.remove(&a),Some(b));
        assert!(self.sizes.remove(&(b-a,a)));
    }
    pub(crate) fn largest(&self)->u32{self.sizes.last().map_or(0,|&(n,_)|n)}
    pub(crate) fn intervals(&self)->usize{self.sizes.len()}
    /// Choose the smallest fitting hole and allocate at its edge. No live
    /// allocation moves; the size index avoids scanning fragmented heaps.
    pub(crate) fn allocate(&mut self,_cursor:u32,n:u32)->Option<u32>{
        if n==0||n>self.len{return None;}
        let &(size,a)=self.sizes.range((n,0)..).next()?;
        let b=a+size;
        self.remove(a,b);self.add(a+n,b);Some(a)
    }
    pub(crate) fn release(&mut self,at:u32,n:u32)->u32{
        let end=at.saturating_add(n).min(self.len);
        if at>=end{return 0;}
        let(mut lo,mut hi)=(at,end);
        let mut already=0;
        if let Some((&a,&b))=self.spans.range(..=at).next_back(){
            if b>=at {
                already+=b.min(end).saturating_sub(at);
                lo=a;hi=hi.max(b);self.remove(a,b);
            }
        }
        while let Some((&a,&b))=self.spans.range(lo..).next(){
            if a>hi{break;}
            already+=b.min(end).saturating_sub(a.max(at));
            hi=hi.max(b);self.remove(a,b);
        }
        self.add(lo,hi);end-at-already
    }
}
/// Keep slab fast-path only while the heap has ample free space.
pub(crate) fn prefer_slab(free:u32,capacity:u32,n:u32)->bool{
    n<32 && free>=capacity-capacity/4 && free>=32
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn best_fit_and_duplicate_release_match_reference(){
        for len in [0,1,31,64,65,257,2048]{
            let mut m=FreeSlots::new(len);
            let mut taken=vec![false;len as usize];let mut cursor=0u32;
            let mut seed=71u64;
            for _ in 0..4000{
                seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let n=((seed>>32)%96)as u32;
                if seed&3!=0{
                    let want=if n==0||n>len{None}else{
                        {
                        let mut best=None;let mut a=0;
                        while a<len {
                            if taken[a as usize]{a+=1;continue;}
                            let mut b=a+1;
                            while b<len&&!taken[b as usize]{b+=1;}
                            if b-a>=n && best.is_none_or(|old|(b-a,a)<old){best=Some((b-a,a));}
                            a=b;
                        }
                        best.map(|(_,a)|a)
                    }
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
    #[test]fn small_requests_preserve_large_tables_under_pressure(){
        let mut m=FreeSlots::new(262144);
        assert_eq!(m.allocate(0,262144),Some(0));
        assert_eq!(m.release(64,12),12);
        assert_eq!(m.release(1024,258),258);
        assert_eq!(m.largest(),258);assert_eq!(m.intervals(),2);
        // Next-fit from 1024 would break the only 258-slot hole.
        assert_eq!(m.allocate(1024,12),Some(64));
        assert_eq!(m.allocate(76,258),Some(1024));
        assert_eq!(m.largest(),0);
        assert_eq!(m.release(0,262144),262144);
        assert_eq!(m.intervals(),1);assert_eq!(m.largest(),262144);
    }
    #[test]fn descriptor_pressure_never_reserves_unused_slab(){
        assert!(prefer_slab(200000,262144,4));
        assert!(!prefer_slab(190000,262144,4));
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
