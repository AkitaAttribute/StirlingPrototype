use std::collections::{BTreeSet,HashMap};
use std::sync::atomic::{AtomicU64,Ordering};
use std::sync::{Mutex,OnceLock};

/// Immutable descriptor identity. The hash map compares the entire record
/// sequence, including mapping generation, rather than accepting hash equality.
#[derive(Hash,Eq,PartialEq)]
struct TableKey { mapping:u64, words:Vec<[u32;3]> }
#[derive(Default)]
struct Tables{frame:u64,keys:HashMap<TableKey,u64>}
static TABLES:OnceLock<Mutex<Tables>>=OnceLock::new();
static NEXT:AtomicU64=AtomicU64::new(1);
pub(crate) fn table_identity(frame:u64,mapping:u64,words:Vec<[u32;3]>)->u64{
    let mut t=TABLES.get_or_init(||Mutex::new(Tables::default())).lock().unwrap_or_else(|e|e.into_inner());
    if t.frame!=frame{t.frame=frame;t.keys.clear();}
    let key=TableKey{mapping,words};
    if let Some(&id)=t.keys.get(&key){return id;}
    let id=NEXT.fetch_add(1,Ordering::Relaxed);
    if t.keys.len()<32768 && key.words.len()<=256{t.keys.insert(key,id);}
    id
}

/// State assignments that are pure setters. Unknown calls invalidate the
/// memo. Bindings are never carried across commands with side effects.
#[derive(Default)]
pub(crate) struct StateChanges { last:HashMap<(u64,u64,u64),[u64;3]> }
impl StateChanges{
    pub(crate) fn clear(&mut self){self.last.clear();}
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
static PAGES:OnceLock<Mutex<Pages>>=OnceLock::new();
pub(crate) fn note_page(page:usize){PAGES.get_or_init(||Mutex::new(Pages::default())).lock().unwrap_or_else(|e|e.into_inner()).note(page);}
pub(crate) fn take_pages()->(bool,Vec<usize>){
    PAGES.get_or_init(||Mutex::new(Pages::default())).lock().unwrap_or_else(|e|e.into_inner()).drain()
}

/// Conservative generation upper bound per bucket. Hash collisions make
/// the bound newer, never older, so they can only cause extra checks.
const BUCKETS:usize=1<<16;
static GENERATIONS:[AtomicU64;BUCKETS]=[const{AtomicU64::new(0)};BUCKETS];
const SHIFT:usize=5;
fn bucket(page:usize)->usize{(page>>SHIFT)&(BUCKETS-1)}
pub(crate) fn wrote(page:usize,generation:u64){GENERATIONS[bucket(page)].fetch_max(generation,Ordering::Release);}
pub(crate) fn range_current(first:usize,last:usize,generation:u64)->bool{
    if generation==0 || first>=last{return false;}
    let a=first>>SHIFT;let b=(last-1)>>SHIFT;
    if b-a>=BUCKETS{return false;}
    (a..=b).all(|p|GENERATIONS[p&(BUCKETS-1)].load(Ordering::Acquire)<=generation)
}
/// A lazy write can only omit eager reconciliation after protection and
/// ownership were actually installed. Partial blocks remain eager.
pub(crate) fn full_block(block:usize,from:usize,to:usize,bytes:usize)->bool{
    bytes!=0 && block>=from && block.checked_add(bytes).is_some_and(|end|end<=to)
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn identical_records_intern_but_mapping_change_does_not(){
        let a=table_identity(900,2,vec![[1,2,3]]);
        assert_eq!(a,table_identity(900,2,vec![[1,2,3]]));
        assert_ne!(a,table_identity(900,2,vec![[1,2,4]]));
        assert_ne!(a,table_identity(900,4,vec![[1,2,3]]));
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
    #[test]fn notifications_coalesce_and_overflow_is_explicit(){
        let mut p=Pages::default();
        for n in 0..40000{p.note(n);p.note(n);}
        let (lost,pages)=p.drain();assert!(lost);assert_eq!(pages.len(),32768);
        assert_eq!(p.drain(),(false,vec![]));
    }
    #[test]fn range_generation_is_conservative_even_with_collisions(){
        let p=0x1234000;
        wrote(p,99);assert!(!range_current(p,p+1,98));
        assert!(range_current(p,p+1,99));
        wrote(p+(BUCKETS<<SHIFT),101);
        assert!(!range_current(p,p+1,100));
        assert!(range_current(p,p+1,101));
        assert!(!range_current(p,p+1,0));
    }
    #[test]fn partial_blocks_cannot_be_admitted(){
        assert!(full_block(65536,65536,131072,65536));
        assert!(!full_block(65536,65537,131072,65536));
        assert!(!full_block(65536,65536,131071,65536));
        assert!(!full_block(usize::MAX,0,usize::MAX,65536));
    }
}
