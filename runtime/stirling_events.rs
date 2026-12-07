use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

pub(crate) const UNMAP: u32 = 1;
pub(crate) const PRESSURE: u32 = 2;
pub(crate) const FLUSH: u32 = 4;
pub(crate) const RECLAIM: u32 = 8;
const INITIAL: u32 = 16;
const SAFETY: u32 = 32;
const PRESSURE_RETRY: u32 = 64;

#[derive(Default)]
struct Policy { last: Option<u64> }
impl Policy {
    fn due(&self, now: u64, pending: u32, pressured: bool) -> u32 {
        let Some(last) = self.last else { return INITIAL; };
        let elapsed = now.saturating_sub(last);
        if pending & FLUSH != 0 { return FLUSH; }
        if elapsed >= 1000 && pending != 0 { return pending; }
        if pressured && elapsed >= 1000 { return PRESSURE_RETRY; }
        // Age-based caches and unobserved allocation/write paths still need a
        // bounded compatibility pass until those lifetimes are authoritative.
        if elapsed >= 5000 { return SAFETY; }
        0
    }
}
struct Gate { pending: AtomicU32, policy: Mutex<Policy> }
impl Gate {
    const fn new() -> Self {
        Self { pending: AtomicU32::new(0), policy: Mutex::new(Policy { last: None }) }
    }
    fn signal(&self, reason: u32) {
        self.pending.fetch_or(reason, Ordering::Release);
    }
    fn pending(&self) -> bool { self.pending.load(Ordering::Acquire) != 0 }
    fn take(&self, now: u64, pressured: bool) -> u32 {
        let mut p = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        let due = p.due(now, self.pending.load(Ordering::Acquire), pressured);
        if due == 0 { return 0; }
        // Events arriving during the maintenance operation remain pending.
        let reasons = due | self.pending.swap(0, Ordering::AcqRel);
        p.last = Some(now);
        reasons
    }
}
static MAINTENANCE: Gate = Gate::new();

pub(crate) fn signal(reason: u32) { MAINTENANCE.signal(reason); }
pub(crate) fn pending() -> bool { MAINTENANCE.pending() }
pub(crate) fn take(now: u64, pressured: bool) -> u32 { MAINTENANCE.take(now, pressured) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_gate_coalesces_without_losing_work() {
        let g = Gate::new();
        assert_eq!(g.take(0, false), INITIAL);
        for _ in 0..10000 { g.signal(UNMAP); }
        g.signal(PRESSURE);
        assert!(g.pending());
        assert_eq!(g.take(999, false), 0);
        assert_eq!(g.take(1000, false), UNMAP | PRESSURE);
        assert!(!g.pending());
        g.signal(UNMAP);
        assert_eq!(g.take(1001, false), 0);
        assert_eq!(g.take(2000, false), UNMAP);
    }
    #[test]
    fn event_gate_idle_and_pressure_fallback() {
        let g = Gate::new();
        assert_eq!(g.take(0, false), INITIAL);
        for now in 1..5000 { assert_eq!(g.take(now, false), 0); }
        assert_eq!(g.take(5000, false), SAFETY);
        assert_eq!(g.take(5999, true), 0);
        assert_eq!(g.take(6000, true), PRESSURE_RETRY);
        g.signal(FLUSH);
        assert_eq!(g.take(6001, false), FLUSH);
    }
    #[test]
    fn event_gate_concurrent_producers() {
        let g = Gate::new();
        std::thread::scope(|s| {
            for reason in [UNMAP, PRESSURE, FLUSH, RECLAIM] {
                let gate = &g;
                s.spawn(move || for _ in 0..10000 { gate.signal(reason); });
            }
        });
        assert_eq!(g.take(0, false), INITIAL | UNMAP | PRESSURE | FLUSH | RECLAIM);
        assert!(!g.pending());
    }
}
