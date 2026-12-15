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
pub(super) fn worthwhile(runs: &[&HostList]) -> bool {
    if runs.len() < 2 { return false; }
    let mut w = 0usize;
    for run in runs {
        w = w.saturating_add(weight(run));
        if w >= MIN_WEIGHT { return true; }
    }
    false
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
                Step::Refresh(shadow, _, _) => {
                    // Full shadow span also covers any widened Batch envelope.
                    f.object(shadow);
                    let (at, len) = shadow.span();
                    f.read(at as usize, len as usize);
                }
                Step::GpuWrite(shadow, at, n) => { f.object(shadow); f.write(*at, *n); }
                Step::Texture(staging) => f.staging(staging),
                Step::Plane((at, n), _) => f.read(*at, *n),
                // Callbacks, placed copy forwarding and lazy ownership have
                // ordering requirements not described by the address alone.
                Step::Run(_) | Step::Host(..) | Step::Placed(_) | Step::GpuOwned(..) => f.unknown = true,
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
    independent(&describe(a, hoisted), &describe(b, &[]))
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
    let weights: Vec<_> = runs.iter().map(|r| weight(r)).collect();
    candidates(&weights, parts).into_iter().find(|&at| safe(&runs[..at], &runs[at..], &[]))
}
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub(super) fn record(total: usize, front: usize, elapsed: Duration) {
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
