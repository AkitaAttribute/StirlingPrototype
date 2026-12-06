//! Independent policies for the second aggressive renderer. No guest pointers are cached.
const SLOTS: usize = 128;
const MIB: u64 = 1 << 20;

#[derive(Clone, Copy, Default)]
struct Entry {
    epoch: u64,
    key: u64,
    kind: u64,
    len: usize,
    words: [u64; 3],
}

/// A bounded cache of guest state setters. The full key and arguments must match;
/// collisions are misses, never false positives. Root tables, views and constants
/// at one stage/slot share a key, because setting one replaces the other.
pub(crate) struct StateMemo {
    epoch: u64,
    entries: [Entry; SLOTS],
}

impl Default for StateMemo {
    fn default() -> Self { Self { epoch: 1, entries: [Entry::default(); SLOTS] } }
}

impl StateMemo {
    pub(crate) fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.entries.fill(Entry::default());
            self.epoch = 1;
        }
    }

    pub(crate) fn repeated(&mut self, key: u64, kind: u64, words: &[u64]) -> bool {
        if words.len() > 3 {
            self.invalidate();
            return false;
        }
        // A multiplicative hash spreads root slots from both stages.
        let index = ((key.wrapping_mul(0x9e3779b97f4a7c15) >> 57) as usize) & (SLOTS - 1);
        let e = &mut self.entries[index];
        if e.epoch == self.epoch && e.key == key && e.kind == kind
            && e.len == words.len() && e.words[..e.len] == *words
        {
            return true;
        }
        let mut values = [0; 3];
        values[..words.len()].copy_from_slice(words);
        *e = Entry { epoch: self.epoch, key, kind, len: words.len(), words: values };
        false
    }
}

/// Four active translators at light load, up to eight for a long backlog on
/// the i7-11700K. This is an admission cap, not affinity or forced preemption.
/// A queued recording always makes progress if there are no active workers.
pub(crate) fn worker_limit(total: usize, queued: usize) -> usize {
    let total = total.max(1);
    (4usize.saturating_add(queued.div_ceil(2))).min(total)
}

/// Best-fit among retired slots; if none fits, reuse the smallest allocator
/// and replace its buffer instead of discarding a more useful larger slot.
pub(crate) fn choose_upload_slot(sizes: impl Iterator<Item=u64>, requested: u64) -> Option<usize> {
    let mut best: Option<(usize, (bool,u64))> = None;
    for (i, size) in sizes.enumerate() {
        let score = (size < requested, size);
        if best.is_none_or(|(_, previous)| score < previous) {
            best = Some((i, score));
        }
    }
    best.map(|(i,_)| i)
}

/// Keep a generous cache of fence-retired bounce buffers while the live DXGI
/// budget permits. Do not reserve or evict in-flight resources.
pub(crate) fn bounce_retention(headroom: Option<u64>) -> u64 {
    headroom.map_or(256*MIB, |free| free.saturating_sub(512*MIB)/3).min(1024*MIB)
}

pub(crate) fn can_add_bounce(headroom: Option<u64>, size: u64) -> bool {
    headroom.is_none_or(|free| size <= free.saturating_sub(512*MIB))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stirling_state_memo_preserves_root_aliases_and_epochs() {
        let mut m=StateMemo::default();
        assert!(!m.repeated(3,4,&[0,8]));
        assert!(m.repeated(3,4,&[0,8]));
        assert!(!m.repeated(4,4,&[0,8]));
        assert!(!m.repeated(3,6,&[0,9,0]));
        assert!(!m.repeated(3,4,&[0,8]));
        assert!(m.repeated(3,4,&[0,8]));
        m.invalidate();
        assert!(!m.repeated(3,4,&[0,8]));
        m.epoch=u64::MAX;
        m.invalidate();
        assert!(!m.repeated(3,4,&[0,8]));
        assert!(!m.repeated(3,4,&[1,2,3,4]));
        assert!(!m.repeated(3,4,&[0,8]));
    }
    #[test]
    fn stirling_state_memo_never_drops_a_changed_setter() {
        let mut m=StateMemo::default();
        let mut oracle=std::collections::HashMap::new();
        let mut seed=0x12345678u64;
        let mut hits=0;
        for i in 0..100_000 {
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if i%137==0 { m.invalidate(); oracle.clear(); }
            let key=(seed>>33)%260;
            let kind=(seed>>22)%3;
            let words=[(seed>>16)%3,(seed>>12)%7,0];
            let expected=oracle.insert(key,(kind,words));
            let repeated=m.repeated(key,kind,&words);
            if repeated { assert_eq!(expected,Some((kind,words))); hits+=1; }
            assert!(m.repeated(key,kind,&words));
        }
        println!("100000 state transitions, {hits} nonconsecutive hits, no false hits");
    }
    #[test]
    fn stirling_worker_admission_scales_and_never_strands() {
        for total in 1..=32 {
            let mut previous=0;
            for queued in 0..=128 {
                let limit=worker_limit(total,queued);
                assert!(limit>=1 && limit<=total && limit>=previous);
                previous=limit;
            }
        }
        assert_eq!(worker_limit(8,0),4);
        assert_eq!(worker_limit(8,8),8);
    }
    #[test]
    fn stirling_bounce_pool_best_fit_and_pressure() {
        let sizes=[64*MIB,8*MIB,32*MIB,16*MIB];
        assert_eq!(choose_upload_slot(sizes.into_iter(),12*MIB),Some(3));
        assert_eq!(choose_upload_slot(sizes.into_iter(),32*MIB),Some(2));
        assert_eq!(choose_upload_slot(sizes.into_iter(),128*MIB),Some(1));
        assert_eq!(choose_upload_slot([].into_iter(),1),None);
        assert_eq!(bounce_retention(Some(400*MIB)),0);
        assert_eq!(bounce_retention(Some(2*1024*MIB)),512*MIB);
        assert_eq!(bounce_retention(Some(6*1024*MIB)),1024*MIB);
        assert!(!can_add_bounce(Some(600*MIB),128*MIB));
        assert!(can_add_bounce(Some(900*MIB),128*MIB));
    }
}
