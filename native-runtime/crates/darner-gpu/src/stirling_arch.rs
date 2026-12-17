use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

/// Work not yet submitted is speculative; submitted work is deadline-critical.
/// Reordering CPU recording does not change GPU submission order.
pub(crate) struct DeadlineQueue<T> {
    urgent: VecDeque<T>,
    speculative: VecDeque<T>,
}
impl<T> DeadlineQueue<T> {
    pub(crate) const fn new() -> Self {
        Self { urgent: VecDeque::new(), speculative: VecDeque::new() }
    }
    pub(crate) fn push(&mut self, work: T, urgent: bool) {
        if urgent { self.urgent.push_back(work); } else { self.speculative.push_back(work); }
    }
    pub(crate) fn pop_front(&mut self) -> Option<T> { self.pop_admitted(true) }
    /// Submitted work always has access to every worker.
    pub(crate) fn pop_admitted(&mut self, speculative: bool) -> Option<T> {
        self.urgent.pop_front().or_else(|| if speculative { self.speculative.pop_front() } else { None })
    }
    pub(crate) fn is_empty(&self) -> bool { self.urgent.is_empty() && self.speculative.is_empty() }
    pub(crate) fn len(&self) -> usize { self.urgent.len() + self.speculative.len() }
    pub(crate) fn urgent_len(&self) -> usize { self.urgent.len() }
    pub(crate) fn promote(&mut self, mut is_urgent: impl FnMut(&T) -> bool) {
        // Stable partition: earlier urgent work keeps its place, and the
        // speculative queue needs no allocations after reaching steady state.
        let n = self.speculative.len();
        for _ in 0..n {
            let x = self.speculative.pop_front().unwrap();
            let urgent = is_urgent(&x);
            self.push(x, urgent);
        }
    }
}
/// Positive-only texture-use cache for a host recording. Full pointer
/// equality is required; a miss or collision always consults the real set.
/// Reset is serialized with recording and clears all entries.
pub(crate) struct RecentTextureUses {
    // Full identities, not hashes. Two ways retain adjacent hot textures
    // without taking the authoritative deferred-state mutex on collisions.
    slots: [[std::sync::atomic::AtomicUsize; 2]; 64],
}
impl Default for RecentTextureUses {
    fn default() -> Self {
        Self { slots: std::array::from_fn(|_| std::array::from_fn(|_| std::sync::atomic::AtomicUsize::new(0))) }
    }
}
impl RecentTextureUses {
    fn slot(key: usize) -> usize {
        ((key as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize
    }
    pub(crate) fn contains(&self, key: usize) -> bool {
        key != 0 && self.slots[Self::slot(key)].iter().any(|way| way.load(Ordering::Acquire) == key)
    }
    pub(crate) fn remember(&self, key: usize) {
        if key == 0 { return; }
        let ways = &self.slots[Self::slot(key)];
        if ways.iter().any(|way| way.load(Ordering::Acquire) == key) { return; }
        // The caller already established authoritative membership. Racing
        // positive insertions can lose a cache entry, never invent one.
        let old = ways[0].swap(key, Ordering::AcqRel);
        if old != 0 && old != key { ways[1].store(old, Ordering::Release); }
    }
    pub(crate) fn clear(&self) {
        for set in &self.slots {
            for way in set { way.store(0, Ordering::Release); }
        }
    }
}
#[cfg(test)]
#[test]
fn texture_use_cache_is_positive_only_and_recording_scoped() {
    let cache = RecentTextureUses::default();
    assert!(!cache.contains(0));
    let a = 0x1000;
    let collisions: Vec<_> = (a+1..a+10000).filter(|&k| RecentTextureUses::slot(k) == RecentTextureUses::slot(a)).take(2).collect();
    let (b, c) = (collisions[0], collisions[1]);
    assert!(!cache.contains(a));
    cache.remember(a);
    assert!(cache.contains(a));
    assert!(!cache.contains(b));
    cache.remember(b);
    assert!(cache.contains(a));
    assert!(cache.contains(b));
    assert!(!cache.contains(c));
    cache.remember(c);
    assert!(!cache.contains(a));
    assert!(cache.contains(b));
    assert!(cache.contains(c));
    cache.clear();
    assert!(!cache.contains(b));
    assert!(!cache.contains(c));
}
/// A byte reservation remains live until its owner has retired. Overflow
/// returns None, never waits for the GPU or competes for another allocation.
pub(crate) struct BytePermit<'a> { used: &'a AtomicU64, bytes: u64 }
impl<'a> BytePermit<'a> {
    pub(crate) fn take(used: &'a AtomicU64, bytes: u64, limit: u64) -> Option<Self> {
        if bytes==0 {return None;}
        used.fetch_update(Ordering::AcqRel,Ordering::Acquire,|old|
            old.checked_add(bytes).filter(|&next|next<=limit)).ok()?;
        Some(Self{used,bytes})
    }
}
impl Drop for BytePermit<'_> {
    fn drop(&mut self){self.used.fetch_sub(self.bytes,Ordering::AcqRel);}
}
#[cfg(test)]
#[test]
fn detile_reservation_bounds_live_bytes_and_releases_on_drop(){
    let used=AtomicU64::new(0);
    let a=BytePermit::take(&used,60,100).unwrap();
    let b=BytePermit::take(&used,40,100).unwrap();
    assert!(BytePermit::take(&used,1,100).is_none());
    drop(a);
    let c=BytePermit::take(&used,60,100).unwrap();
    drop(b);drop(c);
    assert_eq!(used.load(Ordering::Acquire),0);
    assert!(BytePermit::take(&used,u64::MAX,100).is_none());
}
/// Feedback controller, with hysteresis and at least one speculative lane.
pub(crate) fn speculative_lanes(current: usize, total: usize, cpu_percent: f64) -> usize {
    if total == 0 { return 0; }
    let current = current.clamp(1, total);
    if !cpu_percent.is_finite() { return current; }
    if cpu_percent >= 85.0 { current.saturating_sub(1).max(1) }
    else if cpu_percent <= 70.0 { (current + 1).min(total) }
    else { current }
}

/// Runtime feedback: measure completed frame time and process CPU, not an
/// operating-system quota. Urgent recordings always use all available workers.
/// A high-pressure window backs off speculation; when the workload changes
/// the previous frame-time observation is not treated as a regression.
#[derive(Default)]
pub(crate) struct Admission {
    previous_ms: f64,
    previous_draws: f64,
    quiet: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdmissionDecision {
    pub(crate) lanes: usize,
    pub(crate) idle_spin: bool,
}
impl Admission {
    pub(crate) const fn new() -> Self {
        Self { previous_ms: 0., previous_draws: 0., quiet: 0 }
    }
    pub(crate) fn observe(&mut self, current: usize, total: usize, cpu: f64,
        frame_ms: f64, draws: f64, urgent: usize) -> AdmissionDecision {
        self.observe_deadline(current,total,cpu,frame_ms,draws,urgent,0.)
    }
    /// GPU starvation is time with no queued GPU work while the CPU prepares.
    /// Do not throttle speculative recording solely because frames are slow.
    pub(crate) fn observe_deadline(&mut self, current: usize, total: usize, cpu: f64,
        frame_ms: f64, draws: f64, urgent: usize, starvation_ms: f64) -> AdmissionDecision {
        let current = current.clamp(1, total.max(1));
        if total == 0 || !cpu.is_finite() || !frame_ms.is_finite() ||
            !draws.is_finite() || frame_ms <= 0.0 || draws < 0.0 {
            return AdmissionDecision { lanes: current, idle_spin: false };
        }
        let matched = self.previous_draws > 0.0 &&
            (draws / self.previous_draws - 1.0).abs() <= 0.10;
        let slower = matched && frame_ms > self.previous_ms * 1.05;
        let faster = matched && frame_ms < self.previous_ms * 0.95;
        self.previous_ms = frame_ms;
        self.previous_draws = draws;
        // Urgent work is never restricted. Slow frames while urgent work is
        // queued indicate contention, so give it more CPU by removing speculation.
        let starved = starvation_ms.is_finite() && starvation_ms >= 4.0 && starvation_ms >= frame_ms * 0.12;
        if starved && frame_ms > 1000.0/30.0 && cpu < 85.0 {
            self.quiet = 0;
            return AdmissionDecision { lanes: total, idle_spin: false };
        }
        let pressure = cpu >= 85.0 || (cpu >= 72.0 && slower && urgent != 0);
        let lanes = if pressure {
            self.quiet = 0;
            current.saturating_sub(if cpu >= 95.0 { 2 } else { 1 }).max(1)
        } else if cpu <= 75.0 && !slower && urgent == 0 {
            self.quiet = self.quiet.saturating_add(1);
            if self.quiet >= 3 || faster {
                self.quiet = 0;
                (current + 1).min(total)
            } else { current }
        } else {
            self.quiet = 0;
            current
        };
        AdmissionDecision { lanes, idle_spin: cpu < 75.0 && !slower && !starved && frame_ms <= 1000.0/30.0 }
    }
}
/// Additional recording capacity is a bounded experiment, not a process CPU
/// quota. Only urgent work can use reserve lanes. Back off if matched frame
/// throughput worsens, or the CPU loses its spare capacity.
#[derive(Default)]
pub(crate) struct ReserveAdmission {
    previous_ms: f64,
    previous_draws: f64,
    cooldown: u8,
    pending: bool,
    trial_ms: f64,
    trial_draws: f64,
    trial_starvation: f64,
    trial_sum: f64,
    trial_starvation_sum: f64,
    trial_samples: u8,
    quiet_samples: u8,
}
impl ReserveAdmission {
    pub(crate) fn observe(&mut self, base:usize, active:usize, max:usize,
        cpu:f64, ms:f64, draws:f64, starvation:f64, urgent:usize)->usize {
        if base>=max { return base; }
        let active=active.clamp(base,max);
        if !cpu.is_finite() || !ms.is_finite() || !draws.is_finite() ||
            !starvation.is_finite() || ms<=0. || draws<=0. { return active; }
        let matched= self.previous_draws>0. && (draws/self.previous_draws-1.).abs()<=0.1;
        let trial_matched=self.trial_draws>0. && (draws/self.trial_draws-1.).abs()<=0.1;
        let old_ms=self.previous_ms;
        self.previous_ms=ms; self.previous_draws=draws;
        // One instantaneous empty queue is not proof of spare recording
        // capacity: the preceding window may have just drained its backlog.
        if cpu>=88. {
            self.cooldown=5; self.pending=false; self.quiet_samples=0;
            return active.saturating_sub(1).max(base);
        }
        if self.pending {
            if !trial_matched {
                self.pending=false; self.cooldown=3;
                return active.saturating_sub(1).max(base);
            }
            self.trial_sum+=ms;
            self.trial_starvation_sum+=starvation;
            self.trial_samples+=1;
            if self.trial_samples<3 { return active; }
            self.pending=false;
            let avg=self.trial_sum/f64::from(self.trial_samples);
            let avg_starvation=self.trial_starvation_sum/f64::from(self.trial_samples);
            // Keep capacity only for a throughput gain or less GPU starvation
            // without a material throughput regression.
            if avg<self.trial_ms*0.98 ||
                (avg<=self.trial_ms*1.02 && avg_starvation<self.trial_starvation*0.90) {
                self.cooldown=2;
                return active;
            }
            self.cooldown=5;
            return active.saturating_sub(1).max(base);
        }
        if urgent<base && starvation<2. {
            self.quiet_samples=self.quiet_samples.saturating_add(1);
        } else { self.quiet_samples=0; }
        if self.cooldown>0 { self.cooldown-=1; return active; }
        if active<max && cpu<78. && ms>1000./30. && starvation>=4.
            && starvation>=ms*0.12 && urgent>=active*2 && matched && ms<=old_ms*1.10 {
            self.pending=true; self.trial_ms=ms; self.trial_draws=draws;
            self.trial_starvation=starvation; self.trial_sum=0.;
            self.trial_starvation_sum=0.; self.trial_samples=0; self.quiet_samples=0;
            return active+1;
        }
        if active>base && self.quiet_samples>=3 {
            self.cooldown=2; self.quiet_samples=0;
            return active-1;
        }
        active
    }
}
#[cfg(test)]
#[test]
fn reserve_lanes_only_stay_when_matched_frames_improve() {
    let mut a=ReserveAdmission::default();
    assert_eq!(a.observe(8,8,12,66.,95.,10000.,25.,132),8);
    assert_eq!(a.observe(8,8,12,66.,95.,10000.,25.,132),9);
    assert_eq!(a.observe(8,9,12,70.,100.,10000.,26.,0),9);
    assert_eq!(a.observe(8,9,12,70.,85.,10000.,20.,130),9);
    assert_eq!(a.observe(8,9,12,70.,82.,10000.,19.,0),9);
    assert_eq!(a.observe(8,9,12,92.,85.,10000.,20.,130),8);
    let mut b=ReserveAdmission::default();
    assert_eq!(b.observe(8,8,12,65.,90.,10000.,25.,132),8);
    assert_eq!(b.observe(8,8,12,65.,90.,10000.,25.,132),9);
    assert_eq!(b.observe(8,9,12,69.,90.,10000.,25.,132),9);
    assert_eq!(b.observe(8,9,12,69.,90.,10000.,25.,0),9);
    assert_eq!(b.observe(8,9,12,69.,90.,10000.,25.,132),8);
    assert_eq!(b.observe(8,8,12,65.,90.,10000.,25.,132),8);
}
static ALLOW_IDLE_SPIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn idle_spin_allowed() -> bool {
    ALLOW_IDLE_SPIN.load(Ordering::Relaxed)
}
pub(crate) fn set_idle_spin_allowed(value: bool) {
    ALLOW_IDLE_SPIN.store(value, Ordering::Relaxed);
}

/// Only independent raster setters are folded within an uninterrupted packet.
/// Root addresses, descriptor state, pipeline changes and draws are barriers.
/// The entries are offsets, not guest pointers; clearing a packet is O(1).
#[derive(Default)]
pub(crate) struct RasterPacket {
    slots: [Option<usize>; 3],
}
impl RasterPacket {
    pub(crate) fn clear(&mut self) { self.slots = [None; 3]; }
    pub(crate) fn replace(&mut self, words: &mut [u64], slot: usize, op: u64, args: &[u64]) -> bool {
        let Some(entry) = self.slots.get_mut(slot) else { self.clear(); return false };
        if let Some(at) = *entry {
            let header = op | ((args.len() as u64) << 16);
            if words.get(at) == Some(&header) {
                if let Some(dst) = words.get_mut(at+1..at+1+args.len()) {
                    dst.copy_from_slice(args);
                    return true;
                }
            }
        }
        *entry = Some(words.len());
        false
    }
}
/// A reusable packet for consecutive, independent root state setters.
/// No pointer or command list is cached. Only overwritten state before any
/// observer is eliminated, and a different kind or constant offset is a
/// boundary for that slot. Collisions merely lose an optimization.
pub(crate) struct RootPacket { slots: [Option<(u64,usize)>; 32] }
impl Default for RootPacket {
    fn default()->Self { Self { slots:[None;32] } }
}
impl RootPacket {
    pub(crate) fn clear(&mut self) { self.slots.fill(None); }
    pub(crate) fn replace(&mut self, words:&mut [u64], stage:u64, op:u64, args:&[u64])->bool {
        if !(2..=3).contains(&args.len()) { self.clear(); return false; }
        let key=(args[0]<<1)|stage;
        let entry=&mut self.slots[(key as usize)%32];
        let header=op|((args.len() as u64)<<16);
        if let Some((old,at))=*entry {
            if old==key && words.get(at)==Some(&header) {
                if let Some(dst)=words.get_mut(at+1..at+1+args.len()) {
                    if dst[0]==args[0] && (args.len()==2 || dst[2]==args[2]) {
                        dst.copy_from_slice(args);
                        return true;
                    }
                }
            }
        }
        *entry=Some((key,words.len()));
        false
    }
}
#[cfg(test)]
#[test]
fn root_packets_keep_last_value_without_crossing_boundaries() {
    let mut p=RootPacket::default();
    let mut w=Vec::new();
    fn put(p:&mut RootPacket,w:&mut Vec<u64>,stage:u64,op:u64,args:&[u64]) {
        if !p.replace(w,stage,op,args) { w.push(op|((args.len() as u64)<<16));w.extend_from_slice(args); }
    }
    put(&mut p,&mut w,0,7,&[0,10]);
    put(&mut p,&mut w,1,8,&[0,20]);
    put(&mut p,&mut w,0,7,&[0,30]);
    assert_eq!(w.len(),6);assert_eq!(w[2],30);assert_eq!(w[5],20);
    put(&mut p,&mut w,0,9,&[0,50,1]);
    put(&mut p,&mut w,0,9,&[0,60,2]);
    put(&mut p,&mut w,0,9,&[0,70,2]);
    assert_eq!(w.len(),14);assert_eq!(w[12],70);
    p.clear();
    put(&mut p,&mut w,0,9,&[0,80,2]);
    assert_eq!(w.len(),18);
}
/// One writer per 64 work items; no per-item atomic RMW or allocation.
/// Classification remains exact: the caller supplies its authoritative predicate.
pub(crate) fn classify_word(n: usize, word: usize, mut dirty: impl FnMut(usize) -> bool) -> u64 {
    let start = word * 64;
    let mut bits = 0;
    for i in start..n.min(start+64) {
        if dirty(i) { bits |= 1 << (i-start); }
    }
    bits
}
pub(crate) fn compact<T>(items: &mut Vec<T>, masks: &[AtomicU64]) {
    let mut at = 0usize;
    items.retain(|_| {
        let keep = masks[at / 64].load(Ordering::Relaxed) & (1 << (at % 64)) != 0;
        at += 1;
        keep
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_feedback_preserves_urgent_progress_and_hysteresis() {
        let mut q = DeadlineQueue::new();
        q.push(1, false);
        q.push(2, true);
        assert_eq!(q.pop_admitted(false), Some(2));
        assert_eq!(q.pop_admitted(false), None);
        q.promote(|x| *x == 1);
        assert_eq!(q.pop_admitted(false), Some(1));
        let mut n = 8;
        for _ in 0..20 { n = speculative_lanes(n, 8, 90.0); }
        assert_eq!(n, 1);
        assert_eq!(speculative_lanes(n, 8, 77.0), 1);
        assert_eq!(speculative_lanes(n, 8, 60.0), 2);
        assert_eq!(speculative_lanes(8, 8, 60.0), 8);
        assert_eq!(speculative_lanes(3, 8, f64::NAN), 3);
    }
    #[test]
    fn frame_feedback_removes_speculation_not_urgent_capacity() {
        let mut a = Admission::default();
        assert_eq!(a.observe(8, 8, 97., 80., 5000., 3),
            AdmissionDecision { lanes: 6, idle_spin: false });
        assert_eq!(a.observe(6, 8, 79., 90., 5000., 2).lanes, 5);
        // A workload change does not masquerade as a scheduling regression.
        assert_eq!(a.observe(5, 8, 79., 110., 9000., 2).lanes, 5);
        assert_eq!(a.observe(5, 8, 65., 100., 9000., 0).lanes, 6);
        assert_eq!(a.observe(6, 8, 65., 100., 9000., 0).lanes, 6);
        assert_eq!(a.observe(6, 8, 65., 100., 9000., 0).lanes, 6);
        assert_eq!(a.observe(6, 8, 65., 100., 9000., 0).lanes, 7);
        assert_eq!(a.observe(1, 8, 99., 80., 5000., 10).lanes, 1);
        assert!(!a.observe(1, 8, 99., 80., 5000., 10).idle_spin);
    }
    #[test]
    fn starved_gpu_recovers_parallel_recording_even_with_urgent_work() {
        let mut a=Admission::new();
        assert_eq!(a.observe_deadline(2,8,56.,910.,9000.,152,304.),
            AdmissionDecision { lanes:8,idle_spin:false });
        assert_eq!(a.observe_deadline(8,8,98.,90.,9000.,152,30.).lanes,6);
        assert!(!a.observe_deadline(6,8,65.,80.,9000.,0,0.).idle_spin);
    }
    #[test]
    fn deadline_queue_promotes_once_and_preserves_both_orders() {
        let mut q=DeadlineQueue::new();
        for i in 0..100 { q.push(i,false); }
        q.push(100,true);
        q.promote(|i| i%3==0);
        q.promote(|i| i%3==0);
        let mut expected=vec![100];
        expected.extend((0..100).filter(|i| i%3==0));
        expected.extend((0..100).filter(|i| i%3!=0));
        assert_eq!(q.len(),101);
        assert_eq!((0..101).map(|_| q.pop_front().unwrap()).collect::<Vec<_>>(),expected);
        assert!(q.is_empty());
    }
    #[test]
    fn packet_replaces_only_independent_state_before_boundary() {
        let mut p=RasterPacket::default();
        let mut words=vec![];
        assert!(!p.replace(&mut words,0,0,&[1]));
        words.extend([1<<16,1]);
        assert!(!p.replace(&mut words,1,1,&[2]));
        words.extend([1|(1<<16),2]);
        assert!(p.replace(&mut words,0,0,&[3]));
        assert_eq!(words,vec![1<<16,3,1|(1<<16),2]);
        p.clear();
        assert!(!p.replace(&mut words,0,0,&[4]));
    }
    #[test]
    fn dirty_compaction_matches_oracle_for_random_and_partial_words() {
        for n in [0,1,63,64,65,255,1024,10001] {
            let mut items:Vec<usize>=(0..n).collect();
            let pred=|i:usize| i.wrapping_mul(2654435761).rotate_left(7)%13==0;
            let masks:Vec<_>=(0..n.div_ceil(64)).map(|w|AtomicU64::new(classify_word(n,w,pred))).collect();
            compact(&mut items,&masks);
            assert_eq!(items,(0..n).filter(|&i|pred(i)).collect::<Vec<_>>());
        }
    }
}
