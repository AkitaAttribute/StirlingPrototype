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
