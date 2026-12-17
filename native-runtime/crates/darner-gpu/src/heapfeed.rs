//! Title producer announcements, adapted from VODKA's heap event interface.
//! This bridge publishes into the existing watch journal. It intentionally
//! does not assert exclusive GPU ownership or bypass the legacy coherence
//! checks until a single device-local heap and its fence protocol exist.
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
static LAYOUT: OnceLock<(usize,usize,u32)> = OnceLock::new();
static RANGE: OnceLock<(usize,usize)> = OnceLock::new();
static HOOKED: AtomicBool = AtomicBool::new(false);
static EVENTS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static FLIPS: AtomicU64 = AtomicU64::new(0);
static GPU_RANGES: Mutex<Vec<(usize,usize)>> = Mutex::new(Vec::new());
static TRANSIENT: Mutex<(usize,usize)> = Mutex::new((0,0));
pub enum Event { WriteBack, Flip, TransientRetired, TransientRelease, TransientKick, Material, RecordPool, InstanceLists }
pub struct Region { pub name: &'static str, pub from: usize, pub to: usize }
pub(crate) fn layout(total: usize, prefix: usize, kind: u32) { let _ = LAYOUT.set((total,prefix,kind)); }
pub fn reservation(at: usize, len: usize, kind: u32) {
    let Some(&(total,prefix,expected)) = LAYOUT.get() else { return; };
    if len != total || kind != expected || prefix >= total { return; }
    if let (Some(start),Some(end)) = (at.checked_add(prefix),at.checked_add(total)) {
        let _ = RANGE.set((start,end));
    }
}
pub fn hooked() { HOOKED.store(true, Ordering::Release); }
pub fn on() -> bool { HOOKED.load(Ordering::Acquire) && RANGE.get().is_some() }
fn clip(at: usize, len: usize, bounds: (usize,usize)) -> Option<(usize,usize)> {
    let end = at.checked_add(len)?.min(bounds.1);
    let start = at.max(bounds.0);
    (start < end).then(|| (start,end-start))
}
pub fn written(at: usize, len: usize, _event: Event) {
    if !on() { return; }
    let Some((at,len)) = RANGE.get().and_then(|&bounds| clip(at,len,bounds)) else { return; };
    crate::watch::producer_wrote(at,len);
    EVENTS.fetch_add(1,Ordering::Relaxed);
    BYTES.fetch_add(len as u64,Ordering::Relaxed);
}
pub fn cards_own(ranges: &[(usize,usize)]) {
    let mut out = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
    out.clear(); out.extend_from_slice(ranges);
}
pub fn transient_pool(range: (usize,usize)) { *TRANSIENT.lock().unwrap_or_else(|e| e.into_inner()) = range; }
pub fn regions(_regions: &[Region]) {}
pub fn flipped() {
    let n=FLIPS.fetch_add(1,Ordering::Relaxed)+1;
    if n % 300 == 0 {
        tracing::info!(events=EVENTS.swap(0,Ordering::Relaxed),bytes=BYTES.swap(0,Ordering::Relaxed),"title graphics heap producer announcements (journal bridge)");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn clips_to_registered_graphics_heap() {
        assert_eq!(clip(90,20,(100,200)),Some((100,10)));
        assert_eq!(clip(190,20,(100,200)),Some((190,10)));
        assert_eq!(clip(90,10,(100,200)),None);
        assert_eq!(clip(120,0,(100,200)),None);
        assert_eq!(clip(usize::MAX,2,(100,200)),None);
    }
}
