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
        self.allocate_mode(0,n,Strategy::BestSlab)
    }
    /// All strategies use the same directory; no live allocation moves.
    pub(crate) fn allocate_mode(&mut self,cursor:u32,n:u32,mode:Strategy)->Option<u32>{
        if n==0||n>self.len{return None;}
        let (a,b,first)=match mode {
            Strategy::NextExact=>{
                let crossing=self.spans.range(..=cursor).next_back()
                    .and_then(|(&a,&b)|(b.saturating_sub(cursor)>=n).then_some((a,b,cursor)));
                crossing.or_else(||self.spans.range(cursor..).find_map(|(&a,&b)|(b-a>=n).then_some((a,b,a))))
                    .or_else(||self.spans.range(..cursor).find_map(|(&a,&b)|(b-a>=n).then_some((a,b,a))))?
            }
            Strategy::FirstExact=>self.spans.iter().find_map(|(&a,&b)|(b-a>=n).then_some((a,b,a)))?,
            _=>{let &(size,a)=self.sizes.range((n,0)..).next()?;(a,a+size,a)}
        };
        self.remove(a,b);self.add(a,first);self.add(first+n,b);Some(first)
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

 
/// Allocator strategies are retained for differential tests, but the live
/// interval allocator is fixed to BEST EXACT (no periodic mode changes).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
#[repr(u8)]
pub(crate) enum Strategy { BestSlab=0, BestExact=1, NextExact=2, FirstExact=3, Bitmap=4 }
impl Strategy {
    #[cfg(test)]
    const TRIALS:[Self;4]=[Self::BestSlab,Self::BestExact,Self::NextExact,Self::FirstExact];
    pub(crate) fn name(self)->&'static str{match self {
        Self::BestSlab=>"BEST+SLAB",Self::BestExact=>"BEST EXACT",Self::NextExact=>"NEXT EXACT",
        Self::FirstExact=>"FIRST EXACT",Self::Bitmap=>"BITMAP",
    }}
}
use std::sync::atomic::{AtomicU64,Ordering};
static REFUSALS:AtomicU64=AtomicU64::new(0);
pub(crate) fn strategy()->Strategy { Strategy::BestExact }
pub(crate) fn status()->String { "BEST EXACT FIXED".to_owned() }
pub(crate) fn refused(){REFUSALS.fetch_add(1,Ordering::Relaxed);}
pub(crate) fn take_refusals()->u64{REFUSALS.swap(0,Ordering::Relaxed)}
#[cfg(test)]
mod strategy_tests{
    use super::*;
    #[test]fn mixed_placement_oracle_never_moves_or_overlaps_leases(){
        let mut slots=FreeSlots::new(4096);let mut held:Vec<(u32,u32)>=Vec::new();let mut taken=[false;4096];let mut seed=5u64;let mut cursor=0;
        for i in 0..16000{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if !held.is_empty()&&seed&3==0{
                let index=(seed>>16) as usize%held.len();
                let (a,n)=held.swap_remove(index);
                assert_eq!(slots.release(a,n),n);taken[a as usize..(a+n) as usize].fill(false);
            }else{
                let n=1+((seed>>32)%64) as u32;
                let possible=taken.windows(n as usize).any(|w|w.iter().all(|x|!*x));
                let result=slots.allocate_mode(cursor,n,Strategy::TRIALS[(i/97)%4]);
                assert_eq!(result.is_some(),possible);
                if let Some(a)=result{assert!(taken[a as usize..(a+n) as usize].iter().all(|x|!*x));taken[a as usize..(a+n) as usize].fill(true);held.push((a,n));cursor=(a+n)%4096;}
            }
        }
    }
    #[test]fn runtime_strategy_stays_fixed(){
        assert_eq!(strategy(),Strategy::BestExact);
        assert_eq!(status(),"BEST EXACT FIXED");
        for _ in 0..10000 { assert_eq!(strategy(),Strategy::BestExact); }
    }
}

 
/// A shader-selected table descriptor must belong to the guest partition,
/// not the dynamic allocations or null slot at the end of the host heap.
/// The caller provides the guest heap's own address-to-index validation.
pub(crate) fn selected_table_needs_snapshot(
    table: u64,
    host_count: u32,
    selected: u32,
    index: impl FnOnce(u64) -> Option<u32>,
) -> bool {
    table.checked_add(u64::from(selected) * 32)
        .and_then(index)
        .is_none_or(|slot| slot >= host_count)
}

#[cfg(test)]
mod indexed_table_tests {
    use super::selected_table_needs_snapshot;
    #[test]
    fn selected_index_must_not_enter_transient_or_null_slots() {
        let base = 0x10000u64;
        let guest_count = 1_245_184u32;
        let host_count = 999_999 - 262_144;
        let index = |at: u64| {
            let slot = u32::try_from(at.checked_sub(base)? / 32).ok()?;
            (slot < guest_count).then_some(slot)
        };
        let table = base + u64::from(host_count - 8) * 32;
        assert!(!selected_table_needs_snapshot(table, host_count, 0, index));
        assert!(!selected_table_needs_snapshot(table, host_count, 7, index));
        assert!(selected_table_needs_snapshot(table, host_count, 8, index));
        assert!(selected_table_needs_snapshot(table, host_count, 262_151, index));
        assert!(selected_table_needs_snapshot(table, host_count, guest_count, index));
        assert!(selected_table_needs_snapshot(u64::MAX - 15, host_count, 1, index));
    }
    #[test]
    fn uncapped_heap_keeps_valid_indexed_tables_direct() {
        let base = 0x10000u64;
        let count = 1_245_184u32;
        let index = |at: u64| {
            let slot = u32::try_from(at.checked_sub(base)? / 32).ok()?;
            (slot < count).then_some(slot)
        };
        assert!(!selected_table_needs_snapshot(base, count, count - 1, index));
        assert!(selected_table_needs_snapshot(base, count, count, index));
        assert!(selected_table_needs_snapshot(base, 0, 0, index));
    }
}

 
/// Immutable, recording-owned native buffer-view identity. No cache entry
/// can extend the lifetime of a physical slot beyond its recording's fence.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct ViewKey {
    pub(crate) heap: u64,
    pub(crate) record: [u32; 3],
    pub(crate) mapping: u64,
    pub(crate) shadow: u64,
}
#[derive(Default)]
pub(crate) struct RecordingViews {
    views: std::collections::HashMap<ViewKey, u32>,
}
impl RecordingViews {
    pub(crate) fn get(&self, key: &ViewKey) -> Option<u32> { self.views.get(key).copied() }
    pub(crate) fn insert(&mut self, key: ViewKey, index: u32) {
        if self.views.len() < 262_144 { self.views.insert(key, index); }
    }
    pub(crate) fn clear(&mut self) { self.views.clear(); }
}
static VIRTUAL_TABLES: AtomicU64 = AtomicU64::new(0);
static VIRTUAL_LOGICAL: AtomicU64 = AtomicU64::new(0);
static VIRTUAL_NATIVE: AtomicU64 = AtomicU64::new(0);
pub(crate) fn virtual_sample(logical: u32, physical: u32) {
    let tables = VIRTUAL_TABLES.fetch_add(1, Ordering::Relaxed) + 1;
    VIRTUAL_LOGICAL.fetch_add(u64::from(logical), Ordering::Relaxed);
    VIRTUAL_NATIVE.fetch_add(u64::from(physical), Ordering::Relaxed);
    #[cfg(not(test))]
    if tables.is_power_of_two() {
        // Kept here as counters; the host reports them at frame cadence.
    }
    let _ = tables;
}
pub(crate) fn take_virtual_sample() -> (u64, u64, u64) {
    (VIRTUAL_TABLES.swap(0, Ordering::Relaxed), VIRTUAL_LOGICAL.swap(0, Ordering::Relaxed),
     VIRTUAL_NATIVE.swap(0, Ordering::Relaxed))
}
#[cfg(test)]
mod virtual_table_tests {
    use super::*;
    #[test]
    fn logical_table_space_is_independent_of_physical_fragmentation() {
        let mut physical = FreeSlots::new(8);
        assert_eq!(physical.allocate(0, 8), Some(0));
        for i in [0, 2, 4, 6] { assert_eq!(physical.release(i, 1), 1); }
        assert_eq!(physical.allocate(0, 4), None);
        let mut logical = FreeSlots::new(1024);
        let first = logical.allocate(0, 100).unwrap();
        let map: Vec<_> = (0..4).map(|_| physical.allocate(0, 1).unwrap()).collect();
        assert_eq!(map, vec![0, 2, 4, 6]);
        assert_eq!(logical.release(first, 100), 100);
    }
    #[test]
    fn reuse_is_recording_heap_and_generation_specific() {
        let mut views = RecordingViews::default();
        let key = ViewKey { heap: 7, record: [1, 2, 3], mapping: 12, shadow: 19 };
        views.insert(key, 81);
        assert_eq!(views.get(&key), Some(81));
        assert_eq!(views.get(&ViewKey { heap: 8, ..key }), None);
        assert_eq!(views.get(&ViewKey { mapping: 14, ..key }), None);
        assert_eq!(views.get(&ViewKey { shadow: 20, ..key }), None);
        assert_eq!(views.get(&ViewKey { record: [1, 2, 4], ..key }), None);
        views.clear();
        assert_eq!(views.get(&key), None);
    }
}
