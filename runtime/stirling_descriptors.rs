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

 
/// Only placement and slab reservation are adaptive; ABI and fence lifetimes stay fixed.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
#[repr(u8)]
pub(crate) enum Strategy { BestSlab=0, BestExact=1, NextExact=2, FirstExact=3, Bitmap=4 }
impl Strategy {
    const TRIALS:[Self;4]=[Self::BestSlab,Self::BestExact,Self::NextExact,Self::FirstExact];
    fn from_index(i:u8)->Self{Self::TRIALS.get(i as usize).copied().unwrap_or(Self::Bitmap)}
    pub(crate) fn name(self)->&'static str{match self {
        Self::BestSlab=>"BEST+SLAB",Self::BestExact=>"BEST EXACT",Self::NextExact=>"NEXT EXACT",
        Self::FirstExact=>"FIRST EXACT",Self::Bitmap=>"BITMAP",
    }}
}
const WINDOW_SECONDS:f64=300.0;
#[derive(Clone,Copy,Default,Debug)]
pub(crate) struct Sample{pub seconds:f64,pub frames:f64,pub draws:f64,pub drops:f64,pub refusals:u64}
impl Sample{
    fn add(&mut self,s:Self){self.seconds+=s.seconds;self.frames+=s.frames;self.draws+=s.draws;self.drops+=s.drops;self.refusals=self.refusals.saturating_add(s.refusals);}
    pub(crate) fn fps(self)->f64{self.frames/self.seconds.max(0.001)}
    pub(crate) fn drop_rate(self)->f64{1000.0*self.drops/(self.draws+self.drops).max(1.0)}
    pub(crate) fn refusal_rate(self)->f64{self.refusals as f64/self.frames.max(1.0)}
    fn better(self,other:Self)->bool{
        // Never round a nonzero failure rate into a tie with a clean run.
        // Compare correctness proxies first; apply hysteresis only to FPS.
        let quality=self.drop_rate().total_cmp(&other.drop_rate())
            .then_with(||self.refusal_rate().total_cmp(&other.refusal_rate()));
        quality.is_lt() || (quality.is_eq() && self.fps()>other.fps()*1.02)
    }
}
struct Trial {
    mode:Strategy, current:Sample, results:[Option<Sample>;4], windows:u64, challenger:usize, champion_turn:bool,
}
impl Trial {
    fn new(mode:Strategy)->Self{Self{mode,current:Sample::default(),results:[None;4],windows:0,challenger:0,champion_turn:false}}
    fn champion(&self)->Strategy{
        let mut best=None::<(Strategy,Sample)>;
        for (i,s) in self.results.iter().enumerate(){
            if let Some(s)=s{if best.is_none_or(|(_,b)|s.better(b)){best=Some((Strategy::TRIALS[i],*s));}}
        }
        best.map_or(Strategy::BestSlab,|x|x.0)
    }
    fn advance(&mut self,s:Sample)->Option<Sample>{
        self.current.add(s);
        if self.current.seconds<WINDOW_SECONDS{return None;}
        let measured=std::mem::take(&mut self.current);
        self.results[self.mode as usize]=Some(measured);
        self.windows+=1;
        if let Some(i)=self.results.iter().position(Option::is_none){self.mode=Strategy::TRIALS[i];}
        else if !self.champion_turn{self.mode=self.champion();self.champion_turn=true;}
        else {
            let best=self.champion();
            loop{
                let candidate=Strategy::TRIALS[self.challenger%4];self.challenger=(self.challenger+1)%4;
                if candidate!=best{self.mode=candidate;break;}
            }
            self.champion_turn=false;
        }
        Some(measured)
    }
}
use std::sync::{Mutex,OnceLock};
use std::sync::atomic::{AtomicU8,AtomicU64,Ordering};
struct Adaptive{active:AtomicU8,manual:bool,remaining:AtomicU64,trial:Mutex<Trial>,refused:AtomicU64}
fn adaptive()->&'static Adaptive{
    static A:OnceLock<Adaptive>=OnceLock::new();
    A.get_or_init(||{
        let forced=std::env::var("STIRLING_DESCRIPTOR_STRATEGY").ok();
        let fixed=match forced.as_deref(){
            Some("best-slab")=>Some(Strategy::BestSlab),Some("best-exact")=>Some(Strategy::BestExact),
            Some("next-exact")=>Some(Strategy::NextExact),Some("first-exact")=>Some(Strategy::FirstExact),
            _=>None,
        };
        let fixed=if std::env::var_os("DARNER_SLOTS_BITMAP").is_some_and(|v|v=="1"){Some(Strategy::Bitmap)}else{fixed};
        let mode=fixed.unwrap_or(Strategy::BestSlab);
        Adaptive{active:AtomicU8::new(mode as u8),manual:fixed.is_some(),remaining:AtomicU64::new(300),trial:Mutex::new(Trial::new(mode)),refused:AtomicU64::new(0)}
    })
}
pub(crate) fn strategy()->Strategy{Strategy::from_index(adaptive().active.load(Ordering::Acquire))}
pub(crate) fn status()->String{
    let a=adaptive();let mode=strategy().name();
    if a.manual{return format!("{mode} FIXED");}
    let left=a.remaining.load(Ordering::Relaxed);
    format!("{mode} {}:{:02}",left/60,left%60)
}
pub(crate) fn refused(){adaptive().refused.fetch_add(1,Ordering::Relaxed);}
#[derive(Debug)]
pub(crate) struct Report{pub used:Strategy,pub next:Strategy,pub interval:Sample,pub completed:Option<Sample>,pub remaining:u64,pub window:u64,pub scene:bool,pub manual:bool}
pub(crate) fn observe(seconds:f64,frames:f64,draws_per_frame:f64,dropped_per_frame:f64)->Report{
    let a=adaptive();let mut t=a.trial.lock().unwrap_or_else(|e|e.into_inner());
    let used=t.mode;let interval=Sample{seconds,frames,draws:draws_per_frame*frames,drops:dropped_per_frame*frames,refusals:a.refused.swap(0,Ordering::Relaxed)};
    let scene=draws_per_frame>=100.0 && frames>=1.0 && seconds.is_finite() && seconds>0.0 && seconds<=30.0;
    let completed=if scene&&!a.manual{t.advance(interval)}else{None};
    let remaining=(WINDOW_SECONDS-t.current.seconds).max(0.0).ceil() as u64;
    a.remaining.store(remaining,Ordering::Relaxed);
    a.active.store(t.mode as u8,Ordering::Release);
    Report{used,next:t.mode,interval,completed,remaining,window:t.windows,scene,manual:a.manual}
}
#[cfg(test)]
mod adaptive_tests{
    use super::*;
    #[test]fn live_switches_never_move_or_overlap_leases(){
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
    #[test]fn rare_failures_cannot_be_rounded_away_by_faster_fps(){
        let clean=Sample{seconds:300.0,frames:3000.0,draws:3_000_000.0,drops:0.0,refusals:0};
        let fast=Sample{frames:12000.0,draws:12_000_000.0,..clean};
        let rare_drop=Sample{drops:1.0,..fast};
        let rare_refusal=Sample{refusals:1,..fast};
        assert!(clean.better(rare_drop));assert!(!rare_drop.better(clean));
        assert!(clean.better(rare_refusal));assert!(!rare_refusal.better(clean));
        assert!(fast.better(clean));
        let near=Sample{frames:3030.0,draws:3_030_000.0,..clean};
        assert!(!near.better(clean));
        // Normalize by workload rather than comparing absolute counts.
        let low_rate=Sample{drops:2.0,..fast};
        let high_rate=Sample{drops:1.0,..clean};
        assert!(low_rate.better(high_rate));
    }
    #[test]fn evaluates_every_five_minutes_and_prioritizes_correctness(){
        let mut t=Trial::new(Strategy::BestSlab);
        let sample=|seconds,frames,drops|Sample{seconds,frames,draws:frames*1000.0,drops,refusals:0};
        assert!(t.advance(sample(299.0,2990.0,100.0)).is_none());
        assert!(t.advance(sample(1.0,10.0,0.0)).is_some());
        assert_eq!(t.mode,Strategy::BestExact);
        t.advance(sample(300.0,3000.0,0.0));assert_eq!(t.mode,Strategy::NextExact);
        t.advance(sample(300.0,12000.0,1200.0));assert_eq!(t.mode,Strategy::FirstExact);
        t.advance(sample(300.0,2400.0,0.0));assert_eq!(t.mode,Strategy::BestExact);
        t.advance(sample(300.0,3000.0,0.0));assert_ne!(t.mode,Strategy::BestExact);
    }
}
