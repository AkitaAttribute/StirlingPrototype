use std::collections::{BTreeSet,HashMap};
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use std::sync::{Mutex,OnceLock};

/// Immutable descriptor identity. The hash map compares the entire record
/// sequence, including mapping generation, rather than accepting hash equality.
#[derive(Hash,Eq,PartialEq)]
struct TableKey { mapping:u64, words:Vec<[u32;3]> }
#[derive(Default)]
struct Tables{frame:u64,keys:HashMap<TableKey,u64>}
static TABLES:OnceLock<Mutex<Tables>>=OnceLock::new();
static NEXT:AtomicU64=AtomicU64::new(1);
use crate::stirling_renderer::certificates::{Certificate,Version};
struct TableMemo {cert:Certificate, id:u64, mapping:u64, shadow:u64, virtual_table:bool}
const TABLE_MEMOS:usize=256;
static TABLE_PROOF_HITS:AtomicU64=AtomicU64::new(0);
static TABLE_PROOF_MISSES:AtomicU64=AtomicU64::new(0);
pub(crate) fn table_proof_stats()->[u64;2]{
    [TABLE_PROOF_HITS.swap(0,Ordering::Relaxed),TABLE_PROOF_MISSES.swap(0,Ordering::Relaxed)]
}
fn table_range(table:u64,n:u32)->Option<(usize,usize)>{
    let from=usize::try_from(table).ok()?;
    let to=from.checked_add(usize::try_from(n).ok()?.checked_mul(32)?)?;
    Certificate::eligible(from,to).then_some((from,to))
}
#[derive(Default)]
pub(crate) struct LocalTables{
    keys:HashMap<std::sync::Arc<[[u32;3]]>,u64>,
    last:Option<(std::sync::Arc<[[u32;3]]>,u64)>,
    words:Vec<[u32;3]>,
    memo:HashMap<(u64,u32),TableMemo>,
}
impl LocalTables{
    pub(crate) fn clear(&mut self){self.keys.clear();self.last=None;self.words.clear();self.memo.clear();}
    /// A cached identity never bypasses resource preparation. It only
    /// replaces the record read and hash when a guard/owner still certifies
    /// the exact descriptor byte range and mapping generation.
    pub(crate) fn memo_hit(&self,table:u64,n:u32,mapping:u64,shadow:u64,virtual_table:bool)->Option<u64>{
        let m=self.memo.get(&(table,n))?;
        let (from,to)=table_range(table,n)?;
        let same=m.id!=0&&m.mapping==mapping&&m.shadow==shadow&&m.virtual_table==virtual_table
            &&crate::watch::certificate_visible(from,to)&&m.cert.current(from,to,mapping)
            &&crate::watch::changes()==mapping&&crate::heap_hooks::watch_quiet();
        same.then_some(m.id)
    }
    pub(crate) fn memo_begin(&mut self,table:u64,n:u32,mapping:u64)->Option<Version>{
        static ON:OnceLock<bool>=OnceLock::new();
        if !*ON.get_or_init(||std::env::var_os("STIRLING_DESCRIPTOR_CERTIFICATES").is_none_or(|v|v!="0")){return None;}
        let (from,to)=table_range(table,n)?;
        if mapping&1!=0||!crate::watch::certificate_visible(from,to){return None;}
        if self.memo.len()>=TABLE_MEMOS&&!self.memo.contains_key(&(table,n)){return None;}
        let m=self.memo.entry((table,n)).or_insert_with(||TableMemo{cert:Certificate::new(from,to),id:0,mapping:0,shadow:0,virtual_table:false});
        Some(m.cert.version())
    }
    pub(crate) fn memo_publish(&mut self,table:u64,n:u32,mapping:u64,shadow:u64,virtual_table:bool,id:u64,version:Version){
        let Some((from,to))=table_range(table,n)else{return;};
        let Some(m)=self.memo.get_mut(&(table,n))else{return;};
        if crate::watch::changes()!=mapping||!crate::watch::certificate_visible(from,to)||version!=m.cert.version(){return;}
        m.cert.publish(from,to,mapping,version);
        if m.cert.current(from,to,mapping){m.id=id;m.mapping=mapping;m.shadow=shadow;m.virtual_table=virtual_table;}
    }
    pub(crate) fn memo_result(hit:bool){if hit{TABLE_PROOF_HITS.fetch_add(1,Ordering::Relaxed);}else{TABLE_PROOF_MISSES.fetch_add(1,Ordering::Relaxed);}}
    /// Scratch contains no persistent identity; read every record anew.
    pub(crate) fn take_words(&mut self)->Vec<[u32;3]>{std::mem::take(&mut self.words)}
    pub(crate) fn recycle_words(&mut self,mut words:Vec<[u32;3]>){
        words.clear();
        if words.capacity()<=4098 {self.words=words;}
    }
    pub(crate) fn identity(&mut self,words:&[[u32;3]])->u64{
        // Exact standing-table match: no hash lookup, allocation or copy.
        // Mapping/shadow epochs remain in the caller's virtual-table key.
        if let Some((key,id))=&self.last {
            if key.as_ref()==words {return *id;}
        }
        if let Some((key,&id))=self.keys.get_key_value(words){
            self.last=Some((key.clone(),id));
            return id;
        }
        let id=NEXT.fetch_add(1,Ordering::Relaxed);
        if self.keys.len()<32768 && words.len()<=4096{
            let key:std::sync::Arc<[[u32;3]]>=std::sync::Arc::from(words);
            self.keys.insert(key.clone(),id);
            self.last=Some((key,id));
        }
        id
    }
}
#[cfg(test)]
#[test]
fn descriptor_certificate_range_rejects_overflow_and_empty(){
    assert_eq!(table_range(0x10000,1),Some((0x10000,0x10020)));
    assert_eq!(table_range(0x10000,0),None);
    assert_eq!(table_range(u64::MAX,2),None);
    assert_eq!(table_range(0x10000,32769),None);
}
#[cfg(test)]
#[test]
fn standing_table_identity_retains_exact_epoch_and_record_checks(){
    let mut cache=LocalTables::default();
    let a=[[1,2,3],[4,5,6]];
    let b=[[1,2,3],[4,5,7]];
    let id=cache.identity(&a);
    assert_eq!(cache.identity(&a),id);
    assert_ne!(cache.identity(&b),id);
    assert_eq!(cache.identity(&a),id);
    let mut scratch=cache.take_words();
    scratch.extend_from_slice(&a);
    let capacity=scratch.capacity();
    cache.recycle_words(scratch);
    let mut scratch=cache.take_words();
    assert!(scratch.is_empty());
    assert_eq!(scratch.capacity(),capacity);
    scratch.extend_from_slice(&b);
    assert_ne!(cache.identity(&scratch),id);
    cache.recycle_words(scratch);
    cache.clear();
    assert_ne!(cache.identity(&a),id);
}
pub(crate) fn table_identity(frame:u64,mapping:u64,words:Vec<[u32;3]>)->u64{
    let mut t=TABLES.get_or_init(||Mutex::new(Tables::default())).lock().unwrap_or_else(|e|e.into_inner());
    if t.frame!=frame{t.frame=frame;t.keys.clear();}
    if mapping&1!=0{return NEXT.fetch_add(1,Ordering::Relaxed);}
    let key=TableKey{mapping,words};
    if let Some(&id)=t.keys.get(&key){return id;}
    let id=NEXT.fetch_add(1,Ordering::Relaxed);
    if t.keys.len()<32768 && key.words.len()<=256{t.keys.insert(key,id);}
    id
}

/// State assignments that are pure setters. Unknown calls invalidate the
/// memo. Bindings are never carried across commands with side effects.
#[derive(Default)]
pub(crate) struct StateChanges { last:HashMap<(u64,u64,u64),[u64;3]>, roots:HashMap<(u64,u64),u64> }
impl StateChanges{
    pub(crate) fn clear(&mut self){self.last.clear();self.roots.clear();}
    pub(crate) fn root_kind(&mut self,stage:u64,slot:u64,kind:u64){
        if self.roots.insert((stage,slot),kind).is_some_and(|old|old!=kind){self.last.clear();}
    }
    pub(crate) fn repeated(&mut self,op:u64,slot:u64,offset:u64,args:&[u64])->bool{
        if args.len()>3{self.clear();return false;}
        let mut value=[0;3];value[..args.len()].copy_from_slice(args);
        let key=(op,slot,offset);
        if self.last.get(&key)==Some(&value){return true;}
        if self.last.len()>=256{self.clear();}
        self.last.insert(key,value);false
    }
}

/// Each dirty page is held at most once before the texture consumer takes
/// it. Overflow is a global invalidation, never silent loss.
#[derive(Default)]
struct Pages{pages:BTreeSet<usize>,overflow:bool}
impl Pages {
    fn note(&mut self,p:usize){
        if self.pages.len()>=32768 && !self.pages.contains(&p){self.overflow=true;return;}
        self.pages.insert(p);
    }
    fn drain(&mut self)->(bool,Vec<usize>){
        (std::mem::take(&mut self.overflow),std::mem::take(&mut self.pages).into_iter().collect())
    }
}
const PAGE_WORDS:usize=1<<15;
const SUMMARY_WORDS:usize=PAGE_WORDS/64;
static PAGE_BITS:[AtomicU64;PAGE_WORDS]=[const{AtomicU64::new(0)};PAGE_WORDS];
static PAGE_SUMMARY:[AtomicU64;SUMMARY_WORDS]=[const{AtomicU64::new(0)};SUMMARY_WORDS];
static PAGES:OnceLock<Mutex<Pages>>=OnceLock::new();
static CONSUMER:Mutex<()>=Mutex::new(());
static RANGE_OVERFLOW:AtomicBool=AtomicBool::new(false);
const PAGE_BYTES:usize=65536;
const MAX_RANGE_PAGES:usize=32768;
fn page_span(at:usize,len:usize)->Option<std::ops::Range<usize>>{
    if len==0{return Some(0..0);}
    let end=at.checked_add(len)?;
    let first=at/PAGE_BYTES;
    let last=end.div_ceil(PAGE_BYTES);
    if last-first>MAX_RANGE_PAGES{return None;}
    Some(first..last)
}
/// Publish completed writes independently of the lifetime of a journal asking.
/// The consumer resolves physical aliases; oversized ranges request recovery.
pub(crate) fn note_range(at:usize,len:usize){
    match page_span(at,len){
        Some(pages)=>{for p in pages{note_page(p);}},
        None=>{RANGE_OVERFLOW.store(true,Ordering::Release);}
    }
}
pub(crate) fn note_page(page:usize){
    // The memory dependency directory is a separate consumer from the
    // texture event drain. Publishing one never consumes the other's event.
    crate::stirling_renderer::certificates::invalidate_page(page);
    let word=page/64;
    if word<PAGE_WORDS{
        let bit=1u64<<(page%64);
        let prior=PAGE_BITS[word].fetch_or(bit,Ordering::Release);
        if prior==0{PAGE_SUMMARY[word/64].fetch_or(1u64<<(word%64),Ordering::Release);}
    }else{
        PAGES.get_or_init(||Mutex::new(Pages::default())).lock().unwrap_or_else(|e|e.into_inner()).note(page);
    }
}
pub(crate) fn take_pages()->(bool,Vec<usize>){
    let _one=CONSUMER.lock().unwrap_or_else(|e|e.into_inner());
    let (overflow,mut out)=PAGES.get_or_init(||Mutex::new(Pages::default())).lock().unwrap_or_else(|e|e.into_inner()).drain();
    for (s,summary) in PAGE_SUMMARY.iter().enumerate(){
        let mut words=summary.swap(0,Ordering::AcqRel);
        while words!=0{
            let w=s*64+words.trailing_zeros() as usize;
            words&=words-1;
            let mut bits=PAGE_BITS[w].swap(0,Ordering::AcqRel);
            while bits!=0{out.push(w*64+bits.trailing_zeros() as usize);bits&=bits-1;}
        }
    }
    let range_overflow=RANGE_OVERFLOW.swap(false,Ordering::AcqRel);
    (overflow || range_overflow,out)
}

/// Exact-address generations owned by each sparse page-epoch leaf. A group
/// bound is raised before publishing the individual write epoch. A collision
/// with an unrelated guest address cannot force a check of this leaf.
pub(crate) struct EpochLeaf{
    pages:[AtomicU64;1024],
    groups:[AtomicU64;32],
}
impl EpochLeaf{
    pub(crate) fn new()->Self{
        Self{pages:[const{AtomicU64::new(0)};1024],groups:[const{AtomicU64::new(0)};32]}
    }
    pub(crate) fn mark(&self,offset:usize,epoch:u64){
        self.groups[offset/32].fetch_max(epoch,Ordering::Release);
        self.pages[offset].store(epoch,Ordering::Release);
    }
    pub(crate) fn group_current(&self,offset:usize,epoch:u64)->bool{
        self.groups[offset/32].load(Ordering::Acquire)<=epoch
    }
    pub(crate) fn group_end(page:usize,limit:usize)->usize{
        page.saturating_add(32-page%32).min(limit)
    }
}
impl std::ops::Index<usize> for EpochLeaf{
    type Output=AtomicU64;
    fn index(&self,offset:usize)->&Self::Output{&self.pages[offset]}
}
/// A lazy write can only omit eager reconciliation after protection and
/// ownership were actually installed. Partial blocks remain eager.
pub(crate) fn full_block(block:usize,from:usize,to:usize,bytes:usize)->bool{
    bytes!=0 && block>=from && block.checked_add(bytes).is_some_and(|end|end<=to)
}
/// Locate every entry in a sorted key range without scanning unrelated pages.
pub(crate) fn sorted_key_range<T>(entries:&[T],first:usize,end:usize,key:impl Fn(&T)->usize)->std::ops::Range<usize>{
    let lo=entries.partition_point(|entry|key(entry)<first);
    let hi=entries.partition_point(|entry|key(entry)<end);
    lo..hi.max(lo)
}
/// Retain duplicate ownership entries: a block written through distinct copies
/// cannot be marked clean for either one, even when the bytes coincide.
pub(crate) fn sorted_block_range<T>(entries:&[(usize,T)],block:usize)->std::ops::Range<usize>{
    let lo=entries.partition_point(|entry|entry.0<block);
    let hi=entries.partition_point(|entry|entry.0<=block);
    lo..hi
}
#[cfg(test)]mod tests{
    #[test]fn indexed_landing_ranges_match_full_scan(){
        let mut seed=19u64;
        let mut entries=Vec::new();
        for i in 0..8192{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            entries.push(((seed>>32) as usize%1024,i%3));
        }
        entries.sort_unstable_by_key(|e|e.0);
        for block in 0..1100{
            let actual=&entries[sorted_block_range(&entries,block)];
            let expected:Vec<_>=entries.iter().copied().filter(|e|e.0==block).collect();
            assert_eq!(actual,expected);
            let first=block*16;
            let pages=&entries[sorted_key_range(&entries,first,first+16,|e|e.0)];
            let expected:Vec<_>=entries.iter().copied().filter(|e|e.0>=first&&e.0<first+16).collect();
            assert_eq!(pages,expected);
        }
        assert_eq!(sorted_block_range(&[(usize::MAX,0)],usize::MAX),0..1);
    }

    use super::*;
    #[test]fn identical_records_intern_but_mapping_change_does_not(){
        let a=table_identity(900,2,vec![[1,2,3]]);
        assert_eq!(a,table_identity(900,2,vec![[1,2,3]]));
        assert_ne!(a,table_identity(900,2,vec![[1,2,4]]));
        assert_ne!(a,table_identity(900,4,vec![[1,2,3]]));
        assert_ne!(table_identity(900,3,vec![[1,2,3]]),table_identity(900,3,vec![[1,2,3]]));
        let mut local=LocalTables::default();let l=local.identity(&[[1,2,3]]);
        assert_eq!(l,local.identity(&[[1,2,3]]));local.clear();assert_ne!(l,local.identity(&[[1,2,3]]));
    }
    #[test]fn state_change_stream_preserves_distinct_slots_and_values(){
        let mut s=StateChanges::default();
        assert!(!s.repeated(1,0,0,&[7]));
        assert!(!s.repeated(2,0,0,&[8]));
        assert!(s.repeated(1,0,0,&[7]));
        assert!(!s.repeated(1,1,0,&[7]));
        assert!(!s.repeated(1,0,0,&[9]));
        s.clear();assert!(!s.repeated(1,0,0,&[9]));
    }
    #[test]fn root_rebinding_cannot_elide_a_previous_kind(){
        let mut s=StateChanges::default();
        s.root_kind(0,3,0);assert!(!s.repeated(1,3,0,&[3,7]));
        s.root_kind(0,3,0);assert!(s.repeated(1,3,0,&[3,7]));
        s.root_kind(0,3,1);assert!(!s.repeated(2,3,0,&[3,8]));
        s.root_kind(0,3,0);assert!(!s.repeated(1,3,0,&[3,7]));
    }
    #[test]fn notifications_coalesce_and_overflow_is_explicit(){
        let mut p=Pages::default();
        for n in 0..40000{p.note(n);p.note(n);}
        let (lost,pages)=p.drain();assert!(lost);assert_eq!(pages.len(),32768);
        assert_eq!(p.drain(),(false,vec![]));
    }
    #[test]fn leaf_generations_are_exact_by_group_and_table(){
        let a=EpochLeaf::new();let b=EpochLeaf::new();
        a.mark(31,99);a.mark(32,101);
        assert!(!a.group_current(0,98));
        assert!(a.group_current(0,99));
        assert!(!a.group_current(32,100));
        assert!(a.group_current(32,101));
        assert!(b.group_current(0,0));
        assert_eq!(a[31].load(Ordering::Acquire),99);
        a.mark(0,3);
        assert!(!a.group_current(0,98));
        assert_eq!(EpochLeaf::group_end(31,100),32);
        assert_eq!(EpochLeaf::group_end(32,35),35);
    }
    #[test]fn completed_write_spans_are_bounded_and_cover_partial_pages(){
        assert_eq!(page_span(65535,2),Some(0..2));
        assert_eq!(page_span(65536,65536),Some(1..2));
        assert_eq!(page_span(5,0),Some(0..0));
        assert_eq!(page_span(usize::MAX,2),None);
        assert_eq!(page_span(0,(MAX_RANGE_PAGES+1)*PAGE_BYTES),None);
    }
    #[test]fn partial_blocks_cannot_be_admitted(){
        assert!(full_block(65536,65536,131072,65536));
        assert!(!full_block(65536,65537,131072,65536));
        assert!(!full_block(65536,65536,131071,65536));
        assert!(!full_block(usize::MAX,0,usize::MAX,65536));
    }
}
