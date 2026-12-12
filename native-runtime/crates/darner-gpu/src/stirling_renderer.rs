//! Independent live memory dependency and native transfer core.
use std::collections::{HashMap,HashSet};
use std::sync::atomic::{AtomicU64,Ordering::Relaxed};

pub(crate) fn covered_or_insert(spans:&mut Vec<(usize,usize)>,start:usize,end:usize)->bool{
    if start>=end{return true;}
    let first=spans.partition_point(|&(_,b)|b<start);
    if let Some(&(a,b))=spans.get(first){if a<=start&&end<=b{return true;}}
    let(mut lo,mut hi,mut last)=(start,end,first);
    while let Some(&(a,b))=spans.get(last){if a>hi{break;}lo=lo.min(a);hi=hi.max(b);last+=1;}
    spans.splice(first..last,std::iter::once((lo,hi)));false
}

#[derive(Default)]
pub(crate) struct Recording{
    reads:HashMap<usize,Vec<(usize,usize)>>,
    exact:HashSet<(usize,usize,usize)>,
    writes:HashSet<(usize,usize,usize)>,
}
impl Recording{
    pub(crate) fn read(&mut self,id:usize,at:usize,len:usize,merge:bool)->bool{
        if merge&&len!=0{!covered_or_insert(self.reads.entry(id).or_default(),at,at.saturating_add(len))}
        else{self.exact.insert((id,at,len))}
    }
    pub(crate) fn write(&mut self,id:usize,at:usize,len:usize)->bool{self.writes.insert((id,at,len))}
    pub(crate) fn clear(&mut self){self.reads.clear();self.exact.clear();self.writes.clear();}
    pub(crate) fn trim(&mut self){self.clear();self.reads.shrink_to(128);self.exact.shrink_to(128);self.writes.shrink_to(128);}
}

const SHIFT:usize=20;
const MAX_CELLS:usize=64;
fn cells(a:usize,b:usize)->Option<std::ops::RangeInclusive<usize>>{
    if a>=b{return None;}let lo=a>>SHIFT;let hi=(b-1)>>SHIFT;
    (hi-lo<MAX_CELLS).then_some(lo..=hi)
}
fn overlaps(a:(usize,usize),b:(usize,usize))->bool{a.0<b.1&&b.0<a.1}
/// Submission-scoped resource directory: reverse lookup by address and by
/// physical alias notifications. Wide windows cannot explode the index.
#[derive(Default)]
pub(crate) struct Visibility{
    resources:HashMap<usize,(usize,usize)>,
    buckets:HashMap<usize,HashSet<usize>>,
    wide:HashSet<usize>,hits:HashSet<usize>,
    indexed:bool,
}
impl Visibility{
    pub(crate) fn get(&self,key:&usize)->Option<&(usize,usize)>{self.resources.get(key)}
    pub(crate) fn len(&self)->usize{self.resources.len()}
    pub(crate) fn is_empty(&self)->bool{self.resources.is_empty()}
    #[cfg(test)]
    pub(crate) fn contains_key(&self,key:&usize)->bool{self.resources.contains_key(key)}
    pub(crate) fn clear(&mut self){self.resources.clear();self.buckets.clear();self.wide.clear();self.hits.clear();self.indexed=false;}
    pub(crate) fn insert(&mut self,key:usize,range:(usize,usize))->Option<(usize,usize)>{
        if self.resources.get(&key)==Some(&range){return Some(range);}
        let old=self.remove(&key);self.resources.insert(key,range);
        if self.indexed{Self::index_range(&mut self.buckets,&mut self.wide,key,range);}
        old
    }
    fn index_range(buckets:&mut HashMap<usize,HashSet<usize>>,wide:&mut HashSet<usize>,key:usize,range:(usize,usize)){
        if let Some(c)=cells(range.0,range.1){for b in c{buckets.entry(b).or_default().insert(key);}}
        else{wide.insert(key);}
    }
    fn ensure_index(&mut self){
        if self.indexed{return;}
        for (&key,&range) in &self.resources{
            Self::index_range(&mut self.buckets,&mut self.wide,key,range);
        }
        self.indexed=true;
    }
    pub(crate) fn remove(&mut self,key:&usize)->Option<(usize,usize)>{
        let old=self.resources.remove(key)?;
        if !self.indexed{return Some(old);}
        if let Some(c)=cells(old.0,old.1){for b in c{
            if let Some(ids)=self.buckets.get_mut(&b){ids.remove(key);if ids.is_empty(){self.buckets.remove(&b);}}
        }}else{self.wide.remove(key);}Some(old)
    }
    fn candidates(&mut self,span:(usize,usize)){
        if span.0>=span.1{return;}
        let resources=&self.resources;
        if let Some(c)=cells(span.0,span.1){
            for b in c{if let Some(ids)=self.buckets.get(&b){self.hits.extend(ids.iter().copied().filter(|id|overlaps(resources[id],span)));}}
            self.hits.extend(self.wide.iter().copied().filter(|id|overlaps(resources[id],span)));
        }else{self.hits.extend(resources.iter().filter_map(|(&id,&r)|overlaps(r,span).then_some(id)));}
    }
    pub(crate) fn invalidate(&mut self,at:usize,end:usize,aliases:&[usize],page:usize){
        // Most short submissions never need reverse invalidation. Keep
        // their registration path to a single map insertion. Small
        // directories also avoid allocating nested sets for a write.
        if !self.indexed && self.resources.len()<=128{
            self.resources.retain(|_,&mut range|{
                !(at<end&&overlaps(range,(at,end)))
                    && !aliases.iter().any(|&a|a<a.saturating_add(page)&&overlaps(range,(a,a.saturating_add(page))))
            });
            return;
        }
        self.ensure_index();
        self.hits.clear();self.candidates((at,end));
        for &a in aliases{self.candidates((a,a.saturating_add(page)));}
        let mut hits=std::mem::take(&mut self.hits);
        for id in hits.drain(){self.remove(&id);}self.hits=hits;
    }
}
/// All worker lanes read one immutable journal snapshot, with no per-resource
/// copied-page vectors. On epoch change no positive clean decision survives.
pub(crate) fn classify(n:usize,stable:impl Fn()->bool,clean:impl Fn(usize)->bool+Sync,dispatch:impl FnOnce(usize,&(dyn Fn(usize,usize)+Sync)))->Vec<bool>{
    let masks:Vec<AtomicU64>=(0..n.div_ceil(64)).map(|_|AtomicU64::new(0)).collect();
    let work=|lo:usize,hi:usize|{for k in lo..hi{
        let mut bits=0;let start=k*64;
        for i in start..n.min(start+64){if clean(i){bits|=1u64<<(i-start);}}
        masks[k].store(bits,Relaxed);
    }};
    if masks.len()<4{work(0,masks.len());}else{dispatch(masks.len(),&work);}
    if !stable(){return vec![false;n];}
    (0..n).map(|i|masks[i/64].load(Relaxed)&(1u64<<(i%64))!=0).collect()
}

/// Avoid waking workers for fewer than 512 ranges. Group cheap predicates
/// into roughly two chunks per helper instead of atomically claiming each word.
pub(crate) fn classification_grain(words: usize, workers: usize) -> usize {
    if words < 8 || workers == 0 { return words.max(1); }
    words.div_ceil(workers.saturating_mul(2).max(1)).max(2)
}

/// Keep dirty requests in their original storage and ordering. One mask per
/// 64 requests, reusable across flushes. An unstable journal retains ALL
/// requests, including ranges that happened to look clean.
pub(crate) fn retain_dirty<T:Sync>(
    items:&mut Vec<T>,masks:&mut Vec<AtomicU64>,stable:impl FnOnce()->bool,
    dirty:impl Fn(&T)->bool+Sync,dispatch:impl FnOnce(usize,&(dyn Fn(usize,usize)+Sync))
)->(usize,bool){
    let n=items.len();if n==0{return (0,true);}
    masks.resize_with(n.div_ceil(64),||AtomicU64::new(0));
    {
        let items=&*items;let masks=&*masks;
        let work=|lo:usize,hi:usize|{
            for k in lo..hi{
                let start=k*64;let mut bits=0u64;
                for i in start..n.min(start+64){if dirty(&items[i]){bits|=1u64<<(i-start);}}
                masks[k].store(bits,Relaxed);
            }
        };
        dispatch(masks.len(),&work);
    }
    if !stable(){return (0,false);}
    let mut i=0;
    items.retain(|_|{let keep=masks[i/64].load(Relaxed)&(1u64<<(i%64))!=0;i+=1;keep});
    (n-items.len(),true)
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct Packet{pub(crate) first:usize,pub(crate) count:usize,pub(crate) pair_at:u64,pub(crate) words:u32}
#[derive(Default,Debug,PartialEq,Eq)]
pub(crate) struct TransferTotals{pub(crate) used:u64,pub(crate) run_bytes:u64,pub(crate) pair_words:u64}
/// Exact native packet encoder. Preserve unaligned bytes and never widen a
/// CPU write across a potentially GPU-owned word.
pub(crate) fn encode<'a>(resources:impl ExactSizeIterator<Item=&'a [(usize,usize)]>,short:impl Fn(usize,usize)->bool,chunk:usize,runs:&mut Vec<(usize,u64,usize)>,jobs:&mut Vec<(usize,usize,usize,u64)>,mut emit:impl FnMut(Packet))->TransferTotals{
    assert!(chunk>0);runs.clear();jobs.clear();
    let mut t=TransferTotals::default();
    for(id,ranges)in resources.enumerate(){
        let first=runs.len();let mut words=0usize;
        for(block,part)in ranges.chunks(chunk).enumerate(){
            let base=words;
            for &(a,b) in part{let len=b-a;
                if short(a,len){words+=len/4;}
                else{runs.push((a,t.used,len));t.used+=(len as u64).next_multiple_of(16);t.run_bytes+=len as u64;}
            }
            if words!=base{jobs.push((id,block*chunk,block*chunk+part.len(),base as u64*8));}
        }
        emit(Packet{first,count:runs.len()-first,pair_at:t.used,words:words as u32});
        t.used+=(words as u64*8).next_multiple_of(16);t.pair_words+=words as u64;
    }t
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn recording_epochs(){
        let mut r=Recording::default();
        assert!(r.read(1,0,8,true));assert!(r.read(1,16,8,true));assert!(!r.read(1,1,4,true));assert!(r.read(1,4,16,true));assert!(!r.read(1,0,24,true));assert!(r.read(2,0,24,true));
        assert!(r.write(1,0,24));assert!(!r.write(1,0,24));r.clear();assert!(r.read(1,0,24,true));assert!(r.write(1,0,24));assert!(r.read(1,0,0,false));assert!(!r.read(1,0,0,false));
    }
    #[test]fn alias_and_resource_reuse(){
        let mut v=Visibility::default();
        v.insert(1,(0x1000,0x2000));v.insert(2,(0x4000,0x8000));v.insert(3,(0x200000,0x204000));v.insert(4,(0,usize::MAX));
        v.invalidate(0x1010,0x1020,&[0x200000],65536);
        assert!(!v.contains_key(&1));assert!(v.contains_key(&2));assert!(!v.contains_key(&3));assert!(!v.contains_key(&4));
        v.insert(2,(0x300000,0x301000));v.invalidate(0x4000,0x8000,&[],65536);assert!(v.contains_key(&2));v.clear();assert!(v.is_empty());
    }
    #[test]fn reverse_directory_matches_scan(){
        let mut v=Visibility::default();let mut oracle=HashMap::new();let mut seed=17u64;
        for i in 0..20000usize{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id=seed as usize%1024;let a=((seed>>32)as usize%8192)*65536;
            let b=a+if i%71==0{96<<20}else{(i%8+1)*4096};
            if i%3!=0{assert_eq!(v.insert(id,(a,b)),oracle.insert(id,(a,b)));}
            else{let aliases=[a^0x100000,a^0x200000];v.invalidate(a,b,&aliases,65536);oracle.retain(|_,&mut x|!overlaps(x,(a,b))&&!aliases.iter().any(|&a|overlaps(x,(a,a+65536))));assert_eq!(v.resources,oracle);}
        }
    }
    #[test]fn classifier_rejects_racing_epoch(){
        for n in [0,1,63,64,65,513,10001]{
            let d=|n:usize,f:&(dyn Fn(usize,usize)+Sync)|{for i in 0..n{f(i,i+1);}};
            assert_eq!(classify(n,||true,|i|i%3==0,d),(0..n).map(|i|i%3==0).collect::<Vec<_>>());
            assert_eq!(classify(n,||false,|_|true,d),vec![false;n]);
        }
    }
    #[test]fn lazy_reverse_index_matches_small_and_large_invalidation(){
        let mut v=Visibility::default();
        for i in 0..200{v.insert(i,(i*4096,i*4096+4096));}
        assert!(!v.indexed);assert!(v.buckets.is_empty());
        v.invalidate(4096,8192,&[100*4096],4096);
        assert!(v.indexed);assert!(!v.contains_key(&1));assert!(!v.contains_key(&100));
        assert_eq!(v.len(),198);
        v.clear();assert!(!v.indexed);
        for i in 0..64{v.insert(i,(i*4096,i*4096+4096));}
        v.invalidate(4096,8192,&[3*4096],4096);
        assert!(!v.indexed);assert!(v.buckets.is_empty());
        assert!(!v.contains_key(&1));assert!(!v.contains_key(&3));assert_eq!(v.len(),62);
    }
    #[test]
    fn critical_path_classification_grain_preserves_exact_ranges() {
        for n in [0usize, 1, 63, 64, 127, 511, 512, 10014, 10728] {
            for workers in [0, 1, 4, 8, 16] {
                let mut items: Vec<_> = (0..n).collect();
                let expected: Vec<_> = items.iter().copied().filter(|i| i % 10 == 0).collect();
                let mut masks = Vec::new();
                let (skipped, stable) = retain_dirty(&mut items, &mut masks, || true,
                    |i| i % 10 == 0, |words, work| {
                        let grain = classification_grain(words, workers);
                        for start in (0..words).step_by(grain) {
                            work(start, (start + grain).min(words));
                        }
                    });
                assert!(stable);
                assert_eq!(skipped, n - expected.len());
                assert_eq!(items, expected);
            }
        }
    }
    #[test]fn reusable_dirty_masks_preserve_all_requests_on_epoch_change(){
        let mut masks=Vec::new();
        for n in [1,63,64,65,1025,10988,32,0,1000]{
            let original:Vec<usize>=(0..n).collect();let mut items=original.clone();
            let d=|n:usize,f:&(dyn Fn(usize,usize)+Sync)|{for i in (0..n).rev(){f(i,i+1);}};
            let (removed,stable)=retain_dirty(&mut items,&mut masks,||true,|i|i%11==0,d);
            let expected:Vec<_>=original.iter().copied().filter(|i|i%11==0).collect();
            assert!(stable);assert_eq!(items,expected);assert_eq!(removed,n-items.len());
            items=original.clone();
            let (removed,_)=retain_dirty(&mut items,&mut masks,||false,|_|false,d);
            assert_eq!(removed,0);assert_eq!(items,original);
        }
    }
    #[test]fn transfer_layout_exact(){
        let input=[vec![(1,3),(4,12),(16,20),(100,404)],vec![(0,4),(5,7)]];
        let(mut runs,mut jobs,mut packets)=(vec![],vec![],vec![]);
        let t=encode(input.iter().map(Vec::as_slice),|a,n|n<=256&&a%4==0&&n%4==0,2,&mut runs,&mut jobs,|p|packets.push(p));
        assert_eq!(runs,vec![(1,0,2),(100,16,304),(5,352,2)]);
        assert_eq!(jobs,vec![(0,0,2,0),(0,2,4,16),(1,0,2,0)]);
        assert_eq!(packets,vec![Packet{first:0,count:2,pair_at:320,words:3},Packet{first:2,count:1,pair_at:368,words:1}]);assert_eq!(t,TransferTotals{used:384,run_bytes:308,pair_words:4});
    }
}

/// Never wraps or reuses an occupied physical range. Allocation failure
/// leaves the cursor unchanged. A new block gets a new independent cursor.
#[derive(Default)]
pub(crate) struct ArenaCursor{next:u64}
impl ArenaCursor{
    pub(crate) fn reserve(&mut self,capacity:u64,bytes:u64,alignment:u64)->Option<u64>{
        if bytes==0||!alignment.is_power_of_two(){return None;}
        let at=self.next.checked_add(alignment-1)?&!(alignment-1);
        let end=at.checked_add(bytes)?;
        if end>capacity{return None;}
        self.next=end;Some(at)
    }
}
#[cfg(test)]
#[test]fn native_arena_never_reuses_live_offsets(){
    let mut a=ArenaCursor::default();
    assert_eq!(a.reserve(1024,129,64),Some(0));
    assert_eq!(a.reserve(1024,65,256),Some(256));
    assert_eq!(a.reserve(1024,900,64),None);
    assert_eq!(a.reserve(1024,100,64),Some(384));
    assert_eq!(a.reserve(1024,1,3),None);
    assert_eq!(a.reserve(1024,u64::MAX,64),None);
}

/// Project only the written bytes of one mapped physical block into an alias.
/// Do not invalidate an unrelated texture sharing the remainder of a block.
pub(crate) fn alias_write_span(at:usize,len:usize,block:usize,other:usize,size:usize)->Option<(usize,usize)>{
    let lo=at.max(block);
    let hi=at.saturating_add(len).min(block.saturating_add(size));
    if lo>=hi{return None;}
    let start=other.checked_add(lo-block)?;
    start.checked_add(hi-lo)?;
    Some((start,hi-lo))
}
#[cfg(test)]
#[test]fn direct_landing_alias_ranges_are_byte_exact(){
    let b=65536;
    assert_eq!(alias_write_span(b+11,8,b,5*b,b),Some((5*b+11,8)));
    assert_eq!(alias_write_span(2*b-4,12,b,5*b,b),Some((6*b-4,4)));
    assert_eq!(alias_write_span(2*b-4,12,2*b,9*b,b),Some((9*b,8)));
    assert_eq!(alias_write_span(b-1,1,b,5*b,b),None);
    assert_eq!(alias_write_span(b,0,b,5*b,b),None);
    assert_eq!(alias_write_span(b+11,8,b,usize::MAX-4,b),None);
}

/// Persistent resource certificates. The dirty producer invalidates only
/// subscribers of a written page; a guarded clean resource need not walk
/// its copied-page epochs again on each submission. Certificates never
/// cover untracked, open, or otherwise unverifiable memory.
pub(crate) mod certificates {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    const SHARDS: usize = 64;
    pub(crate) const MAX_PAGES: usize = 16;
    pub(crate) const PAGE: usize = 65536;
    type Token = AtomicU64;
    type Subscribers = HashMap<usize, Vec<Weak<Token>>>;
    struct Index {
        shards: [Mutex<Subscribers>; SHARDS],
        unknown: AtomicU64,
    }
    impl Index {
        fn new() -> Self {
            Self { shards: std::array::from_fn(|_| Mutex::new(HashMap::new())), unknown: AtomicU64::new(1) }
        }
        fn page(&self, page: usize) -> std::sync::MutexGuard<'_, Subscribers> {
            self.shards[page % SHARDS].lock().unwrap_or_else(|e| e.into_inner())
        }
        fn invalidate(&self, page: usize) {
            let mut shard = self.page(page);
            if let Some(subs) = shard.get_mut(&page) {
                subs.retain(|weak| {
                    if let Some(token) = weak.upgrade() {
                        token.fetch_add(1, Ordering::Release);
                        true
                    } else { false }
                });
                if subs.is_empty() { shard.remove(&page); }
            }
        }
    }
    static INDEX: OnceLock<Index> = OnceLock::new();
    fn index() -> &'static Index { INDEX.get_or_init(Index::new) }
    static HITS: AtomicU64 = AtomicU64::new(0);
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    static INVALIDATIONS: AtomicU64 = AtomicU64::new(0);
    pub(crate) fn stats() -> [u64; 3] {
        [&HITS, &CHECKS, &INVALIDATIONS].map(|n| n.swap(0, Ordering::Relaxed))
    }
    pub(crate) fn hit() { HITS.fetch_add(1, Ordering::Relaxed); }
    pub(crate) fn check() { CHECKS.fetch_add(1, Ordering::Relaxed); }
    pub(crate) fn invalidate_page(page: usize) {
        if let Some(i) = INDEX.get() { i.invalidate(page); }
    }
    pub(crate) fn invalidate_range(at: usize, len: usize) {
        let Some(i) = INDEX.get() else { return; };
        let Some(end) = at.checked_add(len) else { invalidate_all(); return; };
        if at == end { return; }
        let (first, last) = (at / PAGE, end.div_ceil(PAGE));
        if last - first > 4096 { invalidate_all(); return; }
        for page in first..last { i.invalidate(page); }
    }
    pub(crate) fn invalidate_all() {
        if let Some(i) = INDEX.get() {
            i.unknown.fetch_add(1, Ordering::Release);
            INVALIDATIONS.fetch_add(1, Ordering::Relaxed);
        }
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct Version { local: u64, unknown: u64 }
    pub(crate) struct Certificate {
        token: Arc<Token>,
        first: usize,
        last: usize,
        serial: Mutex<()>,
        seq: AtomicU64,
        local: AtomicU64,
        unknown: AtomicU64,
        mapping: AtomicU64,
        from: AtomicUsize,
        to: AtomicUsize,
    }
    impl Certificate {
        pub(crate) fn eligible(start: usize, end: usize) -> bool {
            end > start && end.div_ceil(PAGE) - start / PAGE <= MAX_PAGES
        }
        pub(crate) fn new(start: usize, end: usize) -> Self {
            assert!(Self::eligible(start, end));
            let (first, last) = (start / PAGE, end.div_ceil(PAGE));
            let token = Arc::new(AtomicU64::new(1));
            let i = index();
            for page in first..last {
                i.page(page).entry(page).or_default().push(Arc::downgrade(&token));
            }
            Self { token, first, last, serial: Mutex::new(()), seq: AtomicU64::new(0),
                local: AtomicU64::new(0), unknown: AtomicU64::new(0), mapping: AtomicU64::new(0),
                from: AtomicUsize::new(0), to: AtomicUsize::new(0) }
        }
        pub(crate) fn version(&self) -> Version {
            Version { local: self.token.load(Ordering::Acquire), unknown: index().unknown.load(Ordering::Acquire) }
        }
        pub(crate) fn invalidate(&self) {
            self.token.fetch_add(1, Ordering::Release);
        }
        /// A hit reads only the resource certificate and its producer-owned
        /// invalidation token. Mapping changes and unknown writes fail closed.
        pub(crate) fn current(&self, from: usize, to: usize, mapping: u64) -> bool {
            let seq = self.seq.load(Ordering::Acquire);
            if seq == 0 || seq & 1 != 0 || mapping & 1 != 0 { return false; }
            let version = Version { local: self.local.load(Ordering::Relaxed), unknown: self.unknown.load(Ordering::Relaxed) };
            let valid = self.from.load(Ordering::Relaxed) <= from &&
                to <= self.to.load(Ordering::Relaxed) && from < to &&
                self.mapping.load(Ordering::Relaxed) == mapping;
            std::sync::atomic::fence(Ordering::Acquire);
            valid && self.seq.load(Ordering::Relaxed) == seq && version == self.version()
        }
        /// Record only a proof obtained after registration and before any
        /// intervening producer event. A racing publication can only lose a
        /// hit, never make a stale proof current.
        pub(crate) fn publish(&self, from: usize, to: usize, mapping: u64, version: Version) {
            if from >= to || from / PAGE < self.first || to.div_ceil(PAGE) > self.last ||
                mapping & 1 != 0 || version != self.version() { return; }
            let _one = self.serial.lock().unwrap_or_else(|e| e.into_inner());
            if version != self.version() { return; }
            // Preserve adjoining proven intervals, but only within exactly
            // the same producer and mapping epoch. Never bridge an unknown gap.
            let (mut from,mut to)=(from,to);
            let (old_from,old_to)=(self.from.load(Ordering::Relaxed),self.to.load(Ordering::Relaxed));
            if self.seq.load(Ordering::Relaxed)!=0 &&
                self.local.load(Ordering::Relaxed)==version.local &&
                self.unknown.load(Ordering::Relaxed)==version.unknown &&
                self.mapping.load(Ordering::Relaxed)==mapping &&
                old_from<old_to && old_from<=to && from<=old_to {
                from=from.min(old_from);to=to.max(old_to);
            }
            self.seq.fetch_add(1, Ordering::AcqRel);
            self.from.store(from, Ordering::Relaxed);
            self.to.store(to, Ordering::Relaxed);
            self.mapping.store(mapping, Ordering::Relaxed);
            self.local.store(version.local, Ordering::Relaxed);
            self.unknown.store(version.unknown, Ordering::Relaxed);
            self.seq.fetch_add(1, Ordering::Release);
        }
    }
    /// Resource-local range certificates: large windows often read a small
    /// range repeatedly. Keep bounded slots, never infer a proof for another
    /// range on a collision. The producer index owns invalidation.
    #[derive(Default)]
    pub(crate) struct RangeCertificates {
        slots: OnceLock<Box<[OnceLock<Certificate>; 8]>>,
    }
    impl RangeCertificates {
        pub(crate) fn get(&self, start:usize,end:usize,from:usize,to:usize)->Option<&Certificate> {
            if from<start || to>end || !Certificate::eligible(from,to) { return None; }
            let (a,b)=if Certificate::eligible(start,end) {(start,end)} else {
                // Subscribe the aligned bucket if it covers this request;
                // a straddling request uses an exact page span instead.
                let first=(from/PAGE/MAX_PAGES)*MAX_PAGES*PAGE;
                let last=first.saturating_add(MAX_PAGES*PAGE);
                if to<=last {(start.max(first),end.min(last))}
                else {(start.max(from/PAGE*PAGE),end.min(to.div_ceil(PAGE).saturating_mul(PAGE)))}
            };
            if !Certificate::eligible(a,b) { return None; }
            let slots=self.slots.get_or_init(||Box::new(std::array::from_fn(|_|OnceLock::new())));
            let key=(a/PAGE).wrapping_mul(0x9e3779b1) ^ (b.div_ceil(PAGE)).rotate_left(7);
            // Aligned buckets share low address bits; probe all slots rather
            // than losing every bucket that hashes to the same location.
            for offset in 0..slots.len() {
                let slot=&slots[(key.wrapping_add(offset))%slots.len()];
                let cert=slot.get_or_init(||Certificate::new(a,b));
                if cert.first==a/PAGE && cert.last==b.div_ceil(PAGE) { return Some(cert); }
            }
            None
        }
        pub(crate) fn invalidate(&self) {
            if let Some(slots)=self.slots.get() {
                for cert in slots.iter().filter_map(OnceLock::get) { cert.invalidate(); }
            }
        }
    }
    impl Drop for Certificate {
        fn drop(&mut self) {
            let weak = Arc::downgrade(&self.token);
            for page in self.first..self.last {
                let mut shard = index().page(page);
                if let Some(subs) = shard.get_mut(&page) {
                    subs.retain(|s| !s.ptr_eq(&weak));
                    if subs.is_empty() { shard.remove(&page); }
                }
            }
        }
    }
    #[cfg(test)]
    static TEST_SERIAL: Mutex<()> = Mutex::new(());
    #[cfg(test)]
    #[test]
    fn large_resource_subrange_proof_is_local_and_resettable() {
        let _test=TEST_SERIAL.lock().unwrap();
        let a=0x9234_0000usize;
        let end=a+64*PAGE;
        let cache=RangeCertificates::default();
        let cert=cache.get(a,end,a+PAGE,a+2*PAGE).unwrap();
        cert.publish(a+PAGE,a+2*PAGE,2,cert.version());
        assert!(cert.current(a+PAGE,a+2*PAGE,2));
        assert!(!cert.current(a+2*PAGE,a+3*PAGE,2));
        invalidate_range(a+40*PAGE,1);
        assert!(cert.current(a+PAGE,a+2*PAGE,2));
        cache.invalidate();
        assert!(!cert.current(a+PAGE,a+2*PAGE,2));
        assert!(cache.get(a,end,a,end).is_none());
    }
    #[cfg(test)]
    #[test]
    fn producer_events_invalidate_only_overlapping_live_certificates() {
        let _test=TEST_SERIAL.lock().unwrap();
        let base = 0x5432_0000usize;
        let a = Certificate::new(base, base+PAGE);
        let b = Certificate::new(base+PAGE, base+2*PAGE);
        let alias = Certificate::new(base+PAGE/2, base+PAGE+8);
        let va = a.version();
        a.publish(base, base+PAGE, 2, va);
        b.publish(base+PAGE, base+2*PAGE, 2, b.version());
        alias.publish(base+PAGE/2, base+PAGE+8, 2, alias.version());
        assert!(a.current(base+8, base+64, 2));
        assert!(alias.current(base+PAGE/2, base+PAGE+8, 2));
        assert!(!a.current(base, base+PAGE, 4));
        invalidate_range(base+7, 1);
        assert!(!a.current(base, base+PAGE, 2));
        assert!(!alias.current(base+PAGE/2, base+PAGE+8, 2));
        assert!(b.current(base+PAGE, base+2*PAGE, 2));
        a.publish(base, base+PAGE, 2, va);
        assert!(!a.current(base, base+PAGE, 2));
        a.publish(base, base+PAGE, 2, a.version());
        assert!(a.current(base, base+PAGE, 2));
        a.invalidate();
        assert!(!a.current(base, base+PAGE, 2));
        invalidate_all();
        assert!(!b.current(base+PAGE, base+2*PAGE, 2));
        drop(a);
        let replacement = Certificate::new(base, base+PAGE);
        assert!(!replacement.current(base, base+PAGE, 2));
        assert!(!Certificate::eligible(base, base+(MAX_PAGES+1)*PAGE));
    }
}
