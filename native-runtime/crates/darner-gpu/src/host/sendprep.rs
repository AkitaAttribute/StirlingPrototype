//! Closed submission groups: adapted from LARP #3326 for Stirling's
//! ordered sender. The caller holds the submission lock across planning,
//! both groups and fence publication; unknown or shared mutable preparation
//! stays in the original submission. Existing cuts and lifetime rules win.
use super::{HostList, Step};
use std::sync::{Arc, atomic::{AtomicU64, Ordering::Relaxed}};
use std::time::Duration;

const MIN_WEIGHT: usize = 96;
const PAGE: usize = crate::watch::PAGE;
type Range = (usize, usize);
#[derive(Default)]
struct Footprint {
    reads: Vec<Range>,
    writes: Vec<Range>,
    mutable: Vec<usize>,
    // Merge actual refresh envelopes per shadow; using the entire shadow
    // can turn unrelated constant-buffer views into multi-GB dependencies.
    refreshes: std::collections::HashMap<usize, Range>,
    unknown: bool,
}

fn page_range(at: usize, len: usize) -> Range {
    if len == 0 { return (0, 0); }
    let end = at.saturating_add(len);
    (at & !(PAGE - 1), end.saturating_add(PAGE - 1) & !(PAGE - 1))
}
fn weight(run: &HostList) -> usize {
    let d = run.deferred();
    d.copies.iter().fold(1usize.saturating_add(d.copies.len()), |w, step| {
        match step {
            Step::Copy(_, _, len) | Step::Fill(_, _, len, _) => w.saturating_add(*len / PAGE),
            _ => w,
        }
    })
}
// Keep work bounded even when game lists repeatedly contain hazards. A
// low-yield scene is sampled again periodically; a successful cut restores
// normal admission. This never gates the ordinary submission path.
#[derive(Default)]
struct Admission {
    frame: u64,
    attempts: u8,
    misses: u8,
    retry_at: u64,
}
impl Admission {
    fn admit(&mut self, frame: u64) -> bool {
        if self.frame != frame {
            self.frame = frame;
            self.attempts = 0;
        }
        if frame < self.retry_at || self.attempts >= 2 { return false; }
        self.attempts += 1;
        true
    }
    fn result(&mut self, cut: bool, elapsed: Duration) {
        if cut {
            self.misses = 0;
            self.retry_at = 0;
        } else {
            self.misses = self.misses.saturating_add(1);
            if self.misses >= 8 {
                self.retry_at = self.frame.saturating_add(8);
            }
        }
        if elapsed >= Duration::from_micros(350) {
            self.attempts = 2;
        }
    }
}
thread_local! {
    static ADMISSION: std::cell::RefCell<Admission> = std::cell::RefCell::new(Admission::default());
}
pub(super) fn admit(frame: u64) -> bool {
    ADMISSION.with(|a| a.borrow_mut().admit(frame))
}
fn unknown(step: &Step) -> bool {
    matches!(step, Step::Run(_) | Step::Host(..) | Step::GpuOwned(..))
}
impl Footprint {
    fn read(&mut self, at: usize, len: usize) { self.reads.push(page_range(at, len)); }
    fn write(&mut self, at: usize, len: usize) { self.writes.push(page_range(at, len)); }
    fn object<T>(&mut self, object: &Arc<T>) { self.mutable.push(Arc::as_ptr(object) as usize); }
    fn staging(&mut self, staging: &Arc<crate::texture::Staging>) {
        self.object(staging);
        let (at, len) = staging.memory();
        self.read(at, len);
    }
    fn upload(&mut self, upload: &crate::texture::PreludeUpload) {
        self.object(&upload.copy);
        self.staging(&upload.staging());
    }
    fn seal(&mut self) {
        let merge = |r: &mut Vec<Range>| {
            let input = std::mem::take(r);
            super::join_ranges(r, input);
        };
        self.reads.extend(self.refreshes.values().copied());
        merge(&mut self.reads);
        merge(&mut self.writes);
        self.mutable.sort_unstable();
        self.mutable.dedup();
    }
}
fn describe(runs: &[&HostList], hoisted: &[crate::texture::PreludeUpload]) -> Footprint {
    let mut f = Footprint::default();
    for upload in hoisted { f.upload(upload); }
    for run in runs {
        let d = run.deferred();
        for step in &d.copies {
            match step {
                Step::Copy(dst, src, n) => { f.read(*src, *n); f.read(*dst, *n); f.write(*dst, *n); }
                Step::Fill(_, src, n, _) => f.read(*src, *n),
                Step::Refresh(shadow, at, n) => {
                    // Batch::add widens per-copy refreshes to an envelope.
                    // Match that envelope rather than the allocation extent.
                    let key = Arc::as_ptr(shadow) as usize;
                    let (a,b) = page_range(*at,*n);
                    if a < b {
                        let span = f.refreshes.entry(key).or_insert((a,b));
                        span.0 = span.0.min(a);
                        span.1 = span.1.max(b);
                    }
                    // Carded refreshes use the ordered sender's owned upload
                    // snapshots. Non-carded shadows remain shared CPU memory.
                    if !shadow.carded() { f.object(shadow); }
                }
                Step::GpuWrite(shadow, at, n) => { f.object(shadow); f.write(*at, *n); }
                Step::Texture(staging) => f.staging(staging),
                Step::Plane((at, n), _) => f.read(*at, *n),
                // Placed copies can forward bytes across lists; overlapping
                // source/destination and destination identity forbid a cut.
                // Disjoint placed copies keep their existing GPU barriers.
                Step::Placed(p) => {
                    f.read(p.src,p.len); f.read(p.dst,p.len);
                    f.write(p.dst,p.len); f.object(&p.shadow);
                }
                // Arbitrary callbacks and lazy ownership cannot be summarized.
                Step::Run(_) | Step::Host(..) | Step::GpuOwned(..) => { f.unknown = true; return f; }
            }
        }
        for upload in d.prelude_uploads.iter().chain(&d.hoisted_uploads) { f.upload(upload); }
        for staging in &d.detiles { f.staging(staging); }
        for &(at, _, n) in &d.writes { f.write(at, n); }
        for &(_, at, shape) in &d.backs { f.write(at, shape.guest_bytes()); }
        for back in &d.texture_backs {
            let (a, b) = back.range();
            f.write(a, b.saturating_sub(a));
        }
        if !d.back_wanted.is_empty() { f.unknown = true; }
    }
    f.seal();
    f
}
fn overlap(a: &[Range], b: &[Range]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].1 <= b[j].0 { i += 1; }
        else if b[j].1 <= a[i].0 { j += 1; }
        else { return true; }
    }
    false
}
fn independent(a: &Footprint, b: &Footprint) -> bool {
    !a.unknown && !b.unknown
        && !a.mutable.iter().any(|p| b.mutable.binary_search(p).is_ok())
        && !overlap(&a.writes, &b.reads)
        && !overlap(&a.reads, &b.writes)
        && !overlap(&a.writes, &b.writes)
}
pub(super) fn safe(a: &[&HostList], b: &[&HostList], hoisted: &[crate::texture::PreludeUpload]) -> bool {
    let a = describe(a, hoisted);
    if a.unknown { return false; }
    let b = describe(b, &[]);
    if !independent(&a,&b) { return false; }
    // Virtual disjointness alone is insufficient: either half may write
    // physical pages also visible through the other half's guest address.
    // Bound the alias proof; large write ranges use the original path.
    alias_safe(&a,&b) && alias_safe(&b,&a)
}
fn alias_safe(a: &Footprint, b: &Footprint) -> bool {
    const MAX_PAGES: usize = 512;
    let pages = a.writes.iter().fold(0usize, |n,(lo,hi)| n.saturating_add((hi-lo)/PAGE));
    if pages > MAX_PAGES { return false; }
    for &(lo,hi) in &a.writes {
        for at in (lo..hi).step_by(PAGE) {
            for alias in crate::inplace::pages_of(at) {
                let end = alias.saturating_add(PAGE);
                if super::touches(&b.reads,alias,end) || super::touches(&b.writes,alias,end) {
                    return false;
                }
            }
        }
    }
    true
}
fn candidates(weights: &[usize], parts: &[usize]) -> Vec<usize> {
    let total = weights.iter().fold(0usize, |a, b| a.saturating_add(*b));
    if weights.len() < 2 || total < MIN_WEIGHT { return Vec::new(); }
    let mut sum = 0usize;
    let mut possible = Vec::new();
    for (i, w) in weights.iter().enumerate().take(weights.len() - 1) {
        sum = sum.saturating_add(*w);
        let at = i + 1;
        // Prefer existing title-submission boundaries for joined work.
        if parts.is_empty() || parts.contains(&at) {
            possible.push((sum.abs_diff(total / 2), at));
        }
    }
    possible.sort_unstable();
    possible.into_iter().take(4).map(|(_, at)| at).collect()
}
pub(super) fn cut(runs: &[&HostList], parts: &[usize]) -> Option<usize> {
    // Bail out before allocating footprints when any step cannot be
    // modeled. Bound the scan and check only the best-balanced boundary;
    // repeated candidate scans dominated the failed previous planner.
    let mut steps = 0usize;
    let mut weights = Vec::with_capacity(runs.len());
    for run in runs {
        let d = run.deferred();
        steps = steps.saturating_add(d.copies.len());
        if steps > 8192 || !d.back_wanted.is_empty() || d.copies.iter().any(unknown) {
            return None;
        }
        drop(d);
        weights.push(weight(run));
    }
    candidates(&weights, parts).into_iter().take(1).find(|&at| safe(&runs[..at], &runs[at..], &[]))
}
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub(super) fn record(total: usize, front: usize, elapsed: Duration) {
    ADMISSION.with(|a| a.borrow_mut().result(front != 0, elapsed));
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(u64::from(front != 0), Relaxed);
    STATS[2].fetch_add(front as u64, Relaxed);
    STATS[3].fetch_add(total as u64, Relaxed);
    STATS[4].fetch_add(elapsed.as_micros() as u64, Relaxed);
}
pub(super) fn line(frames: f64) {
    let [attempts, cuts, front, total, us] = STATS.each_ref().map(|v| v.swap(0, Relaxed));
    if attempts > 0 {
        tracing::info!(target: "stirling::sendprep", attempts, cuts, front, total, planning_ms_per_frame = us as f64 / frames.max(1.0) / 1000.0,
            "closed groups published ahead of remaining preparation");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sendprep_admission_bounds_repeated_failures_and_recovers() {
        let mut a = Admission::default();
        for frame in 1..=4 {
            for _ in 0..2 {
                assert!(a.admit(frame));
                a.result(false,Duration::from_micros(10));
            }
            assert!(!a.admit(frame));
        }
        assert!(!a.admit(5));
        assert!(!a.admit(11));
        assert!(a.admit(12));
        a.result(true,Duration::from_micros(10));
        assert!(a.admit(12));
        a.result(false,Duration::from_micros(500));
        assert!(!a.admit(12));
        assert!(a.admit(13));
    }
    #[test]
    fn sendprep_refresh_envelopes_cover_gaps_not_whole_allocations() {
        let mut a = Footprint::default();
        a.refreshes.insert(1,(PAGE,3*PAGE));
        a.seal();
        let mut b = Footprint::default();
        b.write(2*PAGE,1); b.seal();
        assert!(!independent(&a,&b));
        b.writes.clear(); b.write(4*PAGE,1); b.seal();
        assert!(independent(&a,&b));
    }
    #[test]
    fn sendprep_balances_heavy_submissions_and_keeps_joined_boundaries() {
        assert!(candidates(&[20, 20], &[]).is_empty());
        assert_eq!(candidates(&[24; 8], &[])[0], 4);
        assert_eq!(candidates(&[24; 8], &[3, 6]), vec![3, 6]);
    }
    #[test]
    fn sendprep_rejects_page_aliases_mutable_objects_and_unknown_work() {
        let mut a = Footprint::default();
        a.write(PAGE, 4);
        a.object(&Arc::new(0u32));
        a.seal();
        let mut b = Footprint::default();
        b.read(3 * PAGE, 4);
        b.seal();
        assert!(independent(&a, &b));
        b.read(PAGE + 128, 1); b.seal();
        assert!(!independent(&a, &b));
        let mut c = Footprint::default();
        c.mutable = a.mutable.clone();
        c.seal();
        assert!(!independent(&a, &c));
        c.mutable.clear(); c.unknown = true;
        assert!(!independent(&a, &c));
    }
    #[test]
    fn sendprep_rejects_reverse_and_write_write_hazards() {
        let mut a = Footprint::default();
        a.read(PAGE, 1); a.write(2 * PAGE, 1); a.seal();
        let mut b = Footprint::default();
        b.write(PAGE + 32, 8); b.seal();
        assert!(!independent(&a, &b));
        b.writes.clear(); b.write(2 * PAGE + 32, 8); b.seal();
        assert!(!independent(&a, &b));
    }
}
