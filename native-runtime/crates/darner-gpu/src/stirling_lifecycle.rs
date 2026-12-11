use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::{Mutex, OnceLock};

const TICKS: u64 = 0xffff_ffff;

// The index is updated at actual use/creation, not reconstructed from live objects.
// Readers revalidate reference counts and last use while holding the owner lock.
pub(crate) struct AgeIndex<K: Copy + Ord + Hash> {
    last: HashMap<K,u64>,
    ages: BTreeSet<(u64,K)>,
    cursor: Option<(u64,K)>,
}
impl<K: Copy + Ord + Hash> Default for AgeIndex<K> {
    fn default()->Self { Self{last:HashMap::new(),ages:BTreeSet::new(),cursor:None} }
}
impl<K: Copy + Ord + Hash> AgeIndex<K> {
    pub(crate) fn touch(&mut self,key:K,stamp:u64){
        if let Some(old)=self.last.insert(key,stamp){
            if old==stamp{return;}
            self.ages.remove(&(old&TICKS,key));
        }
        self.ages.insert((stamp&TICKS,key));
    }
    pub(crate) fn remove(&mut self,key:K){
        if let Some(old)=self.last.remove(&key){self.ages.remove(&(old&TICKS,key));}
    }
    pub(crate) fn due(&mut self,now:u64,ms:u64,limit:usize)->Vec<K>{
        if limit==0 || (now&TICKS)*100<ms{return Vec::new();}
        let cutoff=(now&TICKS).saturating_sub(ms.div_ceil(100));
        let mut out=Vec::new();
        let mut last=None;
        let begin=self.cursor.filter(|&(age,_)|age<=cutoff);
        let lower=begin.map_or(std::ops::Bound::Unbounded,std::ops::Bound::Excluded);
        for &(age,k) in self.ages.range((lower,std::ops::Bound::Unbounded)){
            if age>cutoff || out.len()==limit{break;}
            out.push(k); last=Some((age,k));
        }
        // Busy entries do not prevent other expired entries from being considered.
        if out.len()<limit && begin.is_some(){
            for &(age,k) in &self.ages {
                if age>cutoff || Some((age,k))>begin || out.len()==limit{break;}
                out.push(k); last=Some((age,k));
            }
        }
        self.cursor=if out.len()==limit{last}else{None};
        out
    }
}
#[derive(Default)]
struct TextureIndex {
    ages: AgeIndex<usize>,
    spans: HashMap<usize,(usize,usize)>,
    by_start: BTreeSet<(usize,usize)>,
    max_len: usize,
    slot_cursor: Option<(u64,usize)>,
}
impl TextureIndex {
    fn touch(&mut self,id:usize,stamp:u64,range:impl FnOnce()->Option<(usize,usize)>){
        if !self.ages.last.contains_key(&id){
            if let Some((at,n))=range(){
                if n!=0 && at.checked_add(n).is_some(){
                    self.spans.insert(id,(at,n));
                    self.by_start.insert((at,id));
                    self.max_len=self.max_len.max(n);
                }
            }
        }
        self.ages.touch(id,stamp);
    }
    fn remove(&mut self,id:usize){
        self.ages.remove(id);
        if let Some((at,_))=self.spans.remove(&id){self.by_start.remove(&(at,id));}
    }
    fn slot_due(&mut self,now:u64,ms:u64,limit:usize)->Vec<usize>{
        let ordinary=self.ages.cursor.take();
        self.ages.cursor=self.slot_cursor.take();
        let result=self.ages.due(now,ms,limit);
        self.slot_cursor=self.ages.cursor.take();
        self.ages.cursor=ordinary;
        result
    }
    fn overlaps(&self,at:usize,end:usize,out:&mut BTreeSet<usize>){
        if at>=end{return;}
        for &(start,id) in self.by_start.range((at.saturating_sub(self.max_len),0)..(end,0)){
            if self.spans.get(&id).is_some_and(|&(s,n)|s.saturating_add(n)>at && start<end){
                out.insert(id);
            }
        }
    }
}
static TEXTURES:OnceLock<Mutex<TextureIndex>>=OnceLock::new();
static STAGING:OnceLock<Mutex<AgeIndex<usize>>>=OnceLock::new();
type Window=(u64,u64,u64);
static WINDOWS:OnceLock<Mutex<AgeIndex<Window>>>=OnceLock::new();
fn textures()->&'static Mutex<TextureIndex>{TEXTURES.get_or_init(||Mutex::new(TextureIndex::default()))}
fn staging()->&'static Mutex<AgeIndex<usize>>{STAGING.get_or_init(||Mutex::new(AgeIndex::default()))}
fn windows()->&'static Mutex<AgeIndex<Window>>{WINDOWS.get_or_init(||Mutex::new(AgeIndex::default()))}
pub(crate) fn texture_use(id:usize,stamp:u64,range:impl FnOnce()->Option<(usize,usize)>){
    textures().lock().unwrap_or_else(|e|e.into_inner()).touch(id,stamp,range);
}
pub(crate) fn texture_remove(id:usize){textures().lock().unwrap_or_else(|e|e.into_inner()).remove(id);}
pub(crate) fn texture_due(now:u64,ms:u64,limit:usize)->Vec<usize>{
    textures().lock().unwrap_or_else(|e|e.into_inner()).ages.due(now,ms,limit)
}
/// Slot pressure work owns a separate cursor; it cannot consume the normal
/// idle sweep's traversal position. Recheck every candidate at use.
pub(crate) fn texture_slot_due(now:u64,ms:u64,limit:usize)->Vec<usize>{
    textures().lock().unwrap_or_else(|e|e.into_inner()).slot_due(now,ms,limit)
}
pub(crate) fn staging_use(id:usize,stamp:u64){staging().lock().unwrap_or_else(|e|e.into_inner()).touch(id,stamp);}
pub(crate) fn staging_remove(id:usize){staging().lock().unwrap_or_else(|e|e.into_inner()).remove(id);}
pub(crate) fn staging_due(now:u64,ms:u64,limit:usize)->Vec<usize>{
    staging().lock().unwrap_or_else(|e|e.into_inner()).due(now,ms,limit)
}
pub(crate) fn window_use(id:Window,stamp:u64){windows().lock().unwrap_or_else(|e|e.into_inner()).touch(id,stamp);}
pub(crate) fn window_remove(id:Window){windows().lock().unwrap_or_else(|e|e.into_inner()).remove(id);}
pub(crate) fn window_due(now:u64,ms:u64,limit:usize)->Vec<Window>{
    windows().lock().unwrap_or_else(|e|e.into_inner()).due(now,ms,limit)
}

// A background look reserves its deadline *before* dispatching. Completion
// replaces the reservation with a cooldown based on actual retired resources.
// No asynchronous path can bypass the empty-pass backoff.
pub(crate) struct PressureGate {
    next: std::sync::atomic::AtomicU64,
}
impl PressureGate {
    pub(crate) const fn new()->Self{Self{next:std::sync::atomic::AtomicU64::new(0)}}
    pub(crate) fn reserve(&self,now:u64)->bool {
        use std::sync::atomic::Ordering::{Acquire,AcqRel};
        self.next.fetch_update(AcqRel,Acquire,|next|
            (now>=next).then(||now.saturating_add(15_000))).is_ok()
    }
    pub(crate) fn completed(&self,now:u64,delay:u64){
        self.next.store(now.saturating_add(delay),std::sync::atomic::Ordering::Release);
    }
}

// Unmaps are coalesced by address. A bounded overflow is explicit and requests
// a conservative recovery pass instead of silently losing notifications.
#[derive(Default)]
struct Ranges{ranges:BTreeMap<usize,usize>,overflow:bool}
impl Ranges{
    fn add(&mut self,at:usize,len:usize){
        let Some(mut end)=at.checked_add(len) else {self.overflow=true;return;};
        if len==0{self.overflow=true;return;}
        let mut start=at;
        if let Some((&s,&e))=self.ranges.range(..=at).next_back(){
            if e>=at{start=s;end=end.max(e);self.ranges.remove(&s);}
        }
        loop{
            let next=self.ranges.range(start..).next().map(|(&s,&e)|(s,e));
            match next{Some((s,e)) if s<=end=>{end=end.max(e);self.ranges.remove(&s);},_=>break}
        }
        if self.ranges.len()>=8192{self.overflow=true;return;}
        self.ranges.insert(start,end);
    }
}
// A unique deadline per key, with O(log n) insert/removal and O(1) next
// deadline lookup. No scans of unrelated candidates to discover runnable work.
#[derive(Default)]
struct Deadlines {
    by_key:BTreeMap<usize,std::time::Instant>,
    by_time:BTreeSet<(std::time::Instant,usize)>,
}
impl Deadlines {
    fn earlier(&mut self,id:usize,at:std::time::Instant){
        if let Some(&old)=self.by_key.get(&id){
            if old<=at{return;}
            self.by_time.remove(&(old,id));
        }
        self.by_key.insert(id,at);
        self.by_time.insert((at,id));
    }
    fn next(&self)->Option<std::time::Instant>{self.by_time.first().map(|&(at,_)|at)}
    fn pop_due(&mut self,now:std::time::Instant,limit:usize)->Vec<usize>{
        let mut out=Vec::new();
        while out.len()<limit && self.next().is_some_and(|at|at<=now){
            let (_,id)=self.by_time.pop_first().unwrap();
            self.by_key.remove(&id);
            out.push(id);
        }
        out
    }
}
#[cfg(all(windows,not(stirling_standalone)))]
mod live{
    use super::*;
    use std::sync::{Condvar,atomic::{AtomicBool,Ordering}};
    use std::time::{Duration,Instant};
    #[derive(Default)]
    struct Work{ranges:Ranges,first:Option<Instant>,due:Deadlines}
    static WORK:OnceLock<(Mutex<Work>,Condvar)>=OnceLock::new();
    static RECOVER:AtomicBool=AtomicBool::new(false);
    static START:OnceLock<bool>=OnceLock::new();
    fn work()->&'static (Mutex<Work>,Condvar){WORK.get_or_init(||(Mutex::new(Work::default()),Condvar::new()))}
    pub(super) fn note(at:usize,len:usize){
        if !*START.get_or_init(||std::thread::Builder::new().name("stirling-unmap".into()).spawn(run).is_ok()){
            RECOVER.store(true,Ordering::Release);return;
        }
        let (m,c)=work();
        let mut w=m.lock().unwrap_or_else(|e|e.into_inner());
        w.ranges.add(at,len);
        if w.first.is_none(){w.first=Some(Instant::now()+Duration::from_millis(500));c.notify_one();}
    }
    pub(super) fn recover()->bool{RECOVER.swap(false,Ordering::AcqRel)}
    fn run(){
        let (m,c)=work();
        loop{
            let mut w=m.lock().unwrap_or_else(|e|e.into_inner());
            loop{
                let now=Instant::now();
                if w.first.is_some_and(|t|t<=now){
                    let ranges=std::mem::take(&mut w.ranges);
                    w.first=None;
                    if ranges.overflow{RECOVER.store(true,Ordering::Release);}
                    drop(w);
                    let mut ids=BTreeSet::new();
                    {
                        let index=textures().lock().unwrap_or_else(|e|e.into_inner());
                        for (a,b) in ranges.ranges{index.overlaps(a,b,&mut ids);}
                    }
                    w=m.lock().unwrap_or_else(|e|e.into_inner());
                    for id in ids{w.due.earlier(id,now);}
                }
                let now=Instant::now();
                let ids=w.due.pop_due(now,128);
                if !ids.is_empty(){
                    drop(w);
                    let retry=crate::resource::retire_event_candidates(&ids);
                    w=m.lock().unwrap_or_else(|e|e.into_inner());
                    let later=Instant::now()+Duration::from_millis(1000);
                    for id in retry{w.due.earlier(id,later);}
                    // Give recording threads time when large streaming bursts arrive.
                    drop(w);
                    std::thread::yield_now();
                    break;
                }
                let next=w.first.into_iter().chain(w.due.next()).min();
                w=match next{
                    Some(t)=>c.wait_timeout(w,t.saturating_duration_since(Instant::now())).unwrap_or_else(|e|e.into_inner()).0,
                    None=>c.wait(w).unwrap_or_else(|e|e.into_inner()),
                };
            }
        }
    }
}
#[cfg(all(windows,not(stirling_standalone)))]
pub(crate) fn unmapped(at:usize,len:usize){live::note(at,len);}
#[cfg(all(windows,not(stirling_standalone)))]
pub(crate) fn recovery()->bool{live::recover()}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn indexed_age_matches_reference_and_keeps_one_entry(){
        let mut index=AgeIndex::default();
        let mut reference=HashMap::new();
        let mut seed=19u64;
        for t in 1..20000u64{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let k=(seed>>32)%997;
            if t%7==0{index.remove(k);reference.remove(&k);}else{
                let stamp=(t<<32)|t;index.touch(k,stamp);reference.insert(k,stamp);
            }
        }
        let actual:BTreeSet<_>=index.due((20000<<32)|20000,30000,usize::MAX).into_iter().collect();
        let expected:BTreeSet<_>=reference.iter().filter(|(_,s)|(**s&TICKS)<=19700).map(|(&k,_)|k).collect();
        assert_eq!(actual,expected);assert_eq!(index.ages.len(),reference.len());
    }
    #[test]fn busy_entries_do_not_starve_later_candidates(){
        let mut a=AgeIndex::default();
        for k in 0..100{a.touch(k,1);}
        let mut seen=BTreeSet::new();
        for _ in 0..10{seen.extend(a.due(100,100,10));}
        assert_eq!(seen.len(),100);
        a.touch(0,100);assert!(!a.due(100,100,100).contains(&0));
    }
    #[test]fn slot_pressure_cursor_is_bounded_independent_and_fair(){
        let mut index=TextureIndex::default();
        for id in 0..240_481usize {index.touch(id,1,||None);}
        let ordinary=index.ages.due(200,100,4);
        assert_eq!(ordinary,vec![0,1,2,3]);
        let mut seen=BTreeSet::new();
        for _ in 0..30{
            let part=index.slot_due(200,100,8192);
            assert!(part.len()<=8192);
            seen.extend(part);
        }
        assert_eq!(seen.len(),240_481);
        assert_eq!(index.ages.due(200,100,4),vec![4,5,6,7]);
        index.touch(0,200,||None);
        index.remove(1);
        let mut seen=BTreeSet::new();
        for _ in 0..30{seen.extend(index.slot_due(200,100,8192));}
        assert!(!seen.contains(&0));assert!(!seen.contains(&1));
        assert_eq!(seen.len(),240_479);
    }
    #[test]fn pressure_gate_reserves_before_async_dispatch_and_backs_off(){
        let gate=PressureGate::new();
        assert!(gate.reserve(1000));
        for t in 1001..16000 { assert!(!gate.reserve(t)); }
        gate.completed(1200,15000);
        assert!(!gate.reserve(16199));assert!(gate.reserve(16200));
        gate.completed(16300,2000);
        assert!(!gate.reserve(18299));assert!(gate.reserve(18300));
    }
    #[test]fn pressure_gate_allows_only_one_concurrent_reservation(){
        let gate=PressureGate::new();
        let won=std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope|{for _ in 0..16 {
            let gate=&gate;let won=&won;
            scope.spawn(move||{if gate.reserve(1000){won.fetch_add(1,std::sync::atomic::Ordering::Relaxed);}});
        }});
        assert_eq!(won.load(std::sync::atomic::Ordering::Relaxed),1);
    }
    #[test]fn physical_range_queries_include_partial_overlaps_and_drop_reused_ids(){
        let mut i=TextureIndex::default();
        i.touch(1,10,||Some((100,100)));
        i.touch(2,10,||Some((150,10)));
        i.touch(3,10,||Some((200,10)));
        let mut hits=BTreeSet::new();
        i.overlaps(155,200,&mut hits);assert_eq!(hits,BTreeSet::from([1,2]));
        i.remove(1);i.touch(1,11,||Some((900,10)));
        hits.clear();i.overlaps(155,200,&mut hits);assert_eq!(hits,BTreeSet::from([2]));
    }
    #[test]fn deadline_index_orders_and_coalesces_retries(){
        use std::time::{Instant,Duration};
        let now=Instant::now();
        let mut q=Deadlines::default();
        for id in 0..10000{q.earlier(id,now+Duration::from_secs(10));}
        q.earlier(9999,now);
        q.earlier(9999,now+Duration::from_secs(1));
        q.earlier(2,now+Duration::from_secs(1));
        assert_eq!(q.next(),Some(now));
        assert_eq!(q.pop_due(now,128),vec![9999]);
        assert_eq!(q.pop_due(now+Duration::from_secs(1),128),vec![2]);
        assert_eq!(q.by_key.len(),9998);
        assert_eq!(q.by_time.len(),9998);
        assert_eq!(q.pop_due(now+Duration::from_secs(10),128).len(),128);
    }
    #[test]fn unmaps_merge_and_overflow_is_explicit(){
        let mut r=Ranges::default();
        r.add(10,10);r.add(30,10);r.add(20,10);
        assert_eq!(r.ranges,BTreeMap::from([(10,40)]));
        r.add(usize::MAX,2);assert!(r.overflow);
        for x in 0..10000{r.add(100+x*2,1);}
        assert!(r.overflow);assert!(r.ranges.len()<=8192);
    }
}
