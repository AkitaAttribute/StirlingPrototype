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
/// Feedback controller, with hysteresis and at least one speculative lane.
pub(crate) fn speculative_lanes(current: usize, total: usize, cpu_percent: f64) -> usize {
    if total == 0 { return 0; }
    let current = current.clamp(1, total);
    if !cpu_percent.is_finite() { return current; }
    if cpu_percent >= 85.0 { current.saturating_sub(1).max(1) }
    else if cpu_percent <= 70.0 { (current + 1).min(total) }
    else { current }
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
