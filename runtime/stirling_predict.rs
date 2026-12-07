use std::cell::RefCell;
use std::io::{Read, Write};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const N: usize = 4;
const SETS: usize = 64;
const WAYS: usize = 4;
const DISK_LIMIT: usize = 4096;
const FILE: &str = "stirling-command-shapes-v1.bin";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub ops: [u8; N],
}
fn width(op: u8) -> Option<usize> {
    match op { 3 | 4 | 7 | 8 => Some(2), 5 | 6 => Some(3), _ => None }
}
fn header(op: u8) -> Option<u64> {
    Some(u64::from(op) | ((width(op)? as u64) << 16))
}
pub(crate) fn eligible(head: u64) -> bool {
    u8::try_from(head & 0xffff).ok().and_then(header) == Some(head)
}
impl Plan {
    fn decode(stream: &[u64]) -> Option<Self> {
        let mut at = 0;
        let mut ops = [0; N];
        for op in &mut ops {
            let head = *stream.get(at)?;
            if !eligible(head) { return None; }
            *op = head as u8;
            at += 1 + width(*op)?;
            if at > stream.len() { return None; }
        }
        Some(Self { ops })
    }
    pub(crate) fn validate(&self, stream: &[u64]) -> Option<usize> {
        let mut at = 0;
        for op in self.ops {
            if *stream.get(at)? != header(op)? { return None; }
            at += 1 + width(op)?;
            if at > stream.len() { return None; }
        }
        Some(at)
    }
    pub(crate) fn arguments<'a>(&self, stream: &'a [u64], mut run: impl FnMut(u8, &'a [u64])) {
        let mut at = 0;
        for op in self.ops {
            let end = at + 1 + width(op).expect("validated command");
            run(op, &stream[at+1..end]);
            at = end;
        }
    }
}
#[derive(Clone, Copy, Default)]
struct Entry { plan: Option<Plan>, hits: u8 }
struct Cache {
    sets: [[Entry; WAYS]; SETS],
}
#[derive(Debug, PartialEq, Eq)]
enum Lookup { Hit(Plan, usize), Learned, Miss }
fn set(op: u8) -> usize { (usize::from(op) * 11) % SETS }
impl Cache {
    fn new(seeds: &[Plan]) -> Self {
        let mut c = Self { sets: [[Entry::default(); WAYS]; SETS] };
        for p in seeds { c.insert(*p, 2); }
        c
    }
    fn insert(&mut self, p: Plan, hits: u8) {
        let row = &mut self.sets[set(p.ops[0])];
        if row.iter().any(|e| e.plan == Some(p)) { return; }
        let i = row.iter().position(|e| e.plan.is_none())
            .unwrap_or_else(|| row.iter().enumerate().min_by_key(|(_, e)| e.hits).unwrap().0);
        // Age only on capacity pressure, not on an unrelated valid match.
        if row.iter().all(|e| e.plan.is_some()) {
            for e in row.iter_mut() { e.hits /= 2; }
        }
        row[i] = Entry { plan: Some(p), hits };
    }
    fn lookup(&mut self, stream: &[u64]) -> Lookup {
        let Some(&head) = stream.first() else { return Lookup::Miss; };
        if !eligible(head) || stream.len() < N * 3 { return Lookup::Miss; }
        let row = &mut self.sets[set(head as u8)];
        for e in row.iter_mut() {
            if let Some(p) = e.plan {
                if let Some(end) = p.validate(stream) {
                    e.hits = e.hits.saturating_add(1);
                    return if e.hits >= 2 { Lookup::Hit(p, end) } else { Lookup::Learned };
                }
                // A different shape is not evidence that this one is invalid.
            }
        }
        if let Some(p) = Plan::decode(stream) {
            self.insert(p, 1);
            Lookup::Learned
        } else { Lookup::Miss }
    }
}
fn file() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(FILE))
}
fn load() -> Vec<Plan> {
    let mut bytes = Vec::new();
    if let Some(f) = file().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = f.take((DISK_LIMIT * N) as u64).read_to_end(&mut bytes);
    }
    let mut plans = Vec::new();
    for chunk in bytes.chunks_exact(N) {
        let ops: [u8; N] = chunk.try_into().unwrap();
        let p = Plan { ops };
        if ops.iter().all(|&op| width(op).is_some()) && !plans.contains(&p) { plans.push(p); }
    }
    plans
}
static SEEDS: OnceLock<Vec<Plan>> = OnceLock::new();
static PENDING: Mutex<Vec<Plan>> = Mutex::new(Vec::new());
thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::new(SEEDS.get_or_init(load)));
    static PUBLISHED: RefCell<Vec<Plan>> = const { RefCell::new(Vec::new()) };
}
#[derive(Default)]
pub(crate) struct Counters { pub attempts: u64, pub hits: u64, pub learned: u64, pub misses: u64 }
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
pub(crate) fn lookup(stream: &[u64], stats: &mut Counters) -> Option<(Plan, usize)> {
    stats.attempts += 1;
    match CACHE.with(|c| c.borrow_mut().lookup(stream)) {
        Lookup::Hit(p, end) => {
            stats.hits += 1;
            PUBLISHED.with(|seen| {
                let mut seen = seen.borrow_mut();
                if seen.len() >= DISK_LIMIT || seen.contains(&p) { return; }
                if let Ok(mut pending) = PENDING.try_lock() {
                    if pending.len() < DISK_LIMIT {
                        pending.push(p);
                        seen.push(p);
                    }
                }
            });
            Some((p, end))
        }
        Lookup::Learned => { stats.learned += 1; None }
        Lookup::Miss => { stats.misses += 1; None }
    }
}
pub(crate) fn finish(s: Counters) {
    if s.attempts == 0 { return; }
    for (a, v) in STATS.iter().zip([s.attempts,s.hits,s.learned,s.misses]) {
        a.fetch_add(v, Relaxed);
    }
}
pub(crate) fn report() -> [u64; 4] {
    static WRITTEN: OnceLock<Mutex<Vec<Plan>>> = OnceLock::new();
    if let Ok(mut pending) = PENDING.try_lock() {
        if !pending.is_empty() {
            let plans = std::mem::take(&mut *pending);
            drop(pending);
            let written = WRITTEN.get_or_init(|| Mutex::new(SEEDS.get_or_init(load).clone()));
            if let Ok(mut written) = written.try_lock() {
                if let Some(path) = file() {
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                        if let Ok(meta) = f.metadata() {
                            let bytes = meta.len() as usize;
                            if bytes % N == 0 && bytes <= DISK_LIMIT*N {
                                let mut remaining = (DISK_LIMIT*N-bytes)/N;
                                for p in plans {
                                    if remaining == 0 { break; }
                                    if written.contains(&p) { continue; }
                                    if f.write_all(&p.ops).is_err() { break; }
                                    written.push(p);
                                    remaining -= 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    std::array::from_fn(|i| STATS[i].swap(0, Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stream(ops: [u8; N], seed: u64) -> Vec<u64> {
        let mut out = Vec::new();
        for (i, op) in ops.into_iter().enumerate() {
            out.push(header(op).unwrap());
            for a in 0..width(op).unwrap() { out.push(seed + (i*8+a) as u64); }
        }
        out
    }
    #[test] fn learns_and_uses_live_arguments() {
        let mut c=Cache::new(&[]);
        let a=stream([3,5,7,4],10);
        let b=stream([3,5,7,4],100);
        assert_eq!(c.lookup(&a),Lookup::Learned);
        let Lookup::Hit(p,n)=c.lookup(&b) else { panic!("not reused"); };
        assert_eq!(n,b.len());
        let mut got=Vec::new();
        p.arguments(&b,|op,args| got.push((op,args.to_vec())));
        let mut want=Vec::new();
        let mut at=0;
        while at<b.len() {
            let head=b[at]; let end=at+1+(head>>16) as usize;
            want.push((head as u8,b[at+1..end].to_vec())); at=end;
        }
        assert_eq!(got,want);
    }
    #[test] fn rejects_changed_shape_and_truncation() {
        let a=stream([3,5,7,4],0);
        let p=Plan::decode(&a).unwrap();
        for n in 0..a.len() { assert_eq!(p.validate(&a[..n]),None); }
        let mut b=a.clone(); b[3]=4 | (2<<16);
        assert_eq!(p.validate(&b),None);
        b=a.clone(); b[3]=u64::MAX;
        assert_eq!(p.validate(&b),None);
    }
    #[test] fn alternative_is_learned_without_using_failed_candidate() {
        let mut c=Cache::new(&[]);
        let a=stream([3,5,7,4],0); let b=stream([3,6,8,4],0);
        assert_eq!(c.lookup(&a),Lookup::Learned);
        assert!(matches!(c.lookup(&a),Lookup::Hit(..)));
        assert_eq!(c.lookup(&b),Lookup::Learned);
        assert!(matches!(c.lookup(&b),Lookup::Hit(..)));
        assert!(matches!(c.lookup(&a),Lookup::Hit(..)));
    }
    #[test] fn persistent_seeds_are_guarded() {
        let p=Plan{ops:[3,4,7,8]};
        let mut c=Cache::new(&[p]);
        let a=stream(p.ops,2);
        assert_eq!(c.lookup(&a),Lookup::Hit(p,a.len()));
        assert_eq!(c.lookup(&[3,4,5]),Lookup::Miss);
    }
    #[test] fn no_draw_barrier_or_external_can_enter_plan() {
        for op in 0..=64u64 {
            if (3..=8).contains(&op) { continue; }
            assert!(!eligible(op | (2<<16)));
        }
    }
    #[test] fn differential_live_word_sequences() {
        let mut c=Cache::new(&[]);
        let mut seed=1u64;
        for _ in 0..10000 {
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let ops=std::array::from_fn(|i| 3+((seed>>(i*8))%6) as u8);
            let w=stream(ops,seed >> 8);
            if let Lookup::Hit(p,n)=c.lookup(&w) {
                assert_eq!(p.ops,ops); assert_eq!(n,w.len());
                let mut at=0;
                p.arguments(&w, |op,a| {
                    assert_eq!(w[at],header(op).unwrap());
                    assert_eq!(a,&w[at+1..at+1+a.len()]);
                    at+=1+a.len();
                });
                assert_eq!(at,n);
            }
        }
    }
}
