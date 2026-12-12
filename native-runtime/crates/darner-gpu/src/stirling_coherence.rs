//! V2: exact descriptor deltas, guarded dirty classification and ordered scatter packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Epoch {
    pub(crate) writes: u64,
    pub(crate) mapping: u64,
    pub(crate) journal: u64,
}
impl Epoch {
    pub(crate) fn valid(self, after: Self) -> bool { self == after && self.journal != 0 }
}

/// Record-level comparison, without fingerprints or loss of dirty bytes.
/// AVX2 is runtime-dispatched once per range; generic record sizes remain valid.
pub(crate) fn changed_records(last: &mut [u8], records: &[u8], step: usize, first: u32, out: &mut Vec<u32>) {
    if step == 0 { return; }
    let n = last.len().min(records.len()) / step;
    #[cfg(target_arch = "x86_64")]
    if step == 32 && std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: feature checked, each vector is exactly one complete record.
        unsafe { changed32(&mut last[..n*32], &records[..n*32], first, out); }
        return;
    }
    let block = step.saturating_mul(16);
    for (b,(old,new)) in last[..n*step].chunks_mut(block).zip(records[..n*step].chunks(block)).enumerate() {
        if old == new { continue; }
        for (i,(a,c)) in old.chunks_exact_mut(step).zip(new.chunks_exact(step)).enumerate() {
            if a != c { a.copy_from_slice(c); out.push(first+(b*16+i) as u32); }
        }
    }
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable="avx2")]
unsafe fn changed32(last: &mut [u8], records: &[u8], first: u32, out: &mut Vec<u32>) {
    use std::arch::x86_64::*;
    // Compare in cache-line-sized groups and update only changed records.
    for (i,(old,new)) in last.chunks_exact_mut(32).zip(records.chunks_exact(32)).enumerate() {
        let a=unsafe{_mm256_loadu_si256(old.as_ptr().cast())};
        let b=unsafe{_mm256_loadu_si256(new.as_ptr().cast())};
        if _mm256_movemask_epi8(_mm256_cmpeq_epi8(a,b)) != -1 {
            unsafe{_mm256_storeu_si256(old.as_mut_ptr().cast(),b)};
            out.push(first+i as u32);
        }
    }
}

/// Adjacent scatter packets address consecutive pairs in the same upload
/// buffer and the same destination UAV. Never reorder or bridge a gap.
pub(crate) fn scatter_packets(packets: impl IntoIterator<Item=(u64,u32)>) -> impl Iterator<Item=(u64,u32)> {
    let mut packets=packets.into_iter().filter(|&(_,n)|n!=0).peekable();
    std::iter::from_fn(move || {
        let (at,mut words)=packets.next()?;
        while let Some(&(next,n))=packets.peek() {
            let Some(total)=words.checked_add(n) else {break};
            if at.checked_add(u64::from(words)*8)!=Some(next)
                || !at.checked_add(u64::from(total)*8).is_some_and(|end|end<=u64::from(u32::MAX)+1) {break;}
            packets.next();words=total;
        }
        Some((at,words))
    })
}

/// Merge consecutive copy commands only when both byte intervals touch
/// and their resource identity matches. Logical publication records remain
/// separate; no gaps are read and no commands are reordered.
pub(crate) fn contiguous_copies<K: Copy>(
    copies: impl IntoIterator<Item=(K,u64,u64,u64)>,
    same: impl Fn(K,K)->bool,
)->impl Iterator<Item=(K,u64,u64,u64)> {
    let mut pending=copies.into_iter().filter(|&(_,_,_,len)|len!=0).peekable();
    std::iter::from_fn(move || {
        let (key,src,dst,mut len)=pending.next()?;
        while let Some(&(next,from,to,n))=pending.peek(){
            let Some(joined)=len.checked_add(n) else {break};
            if !same(key,next) || src.checked_add(len)!=Some(from)
                || dst.checked_add(len)!=Some(to)
                || src.checked_add(joined).is_none() || dst.checked_add(joined).is_none() {break;}
            pending.next();
            len=joined;
        }
        Some((key,src,dst,len))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn contiguous_readback_preserves_resource_identity_and_byte_order(){
        let input=[(1,0,0,32),(1,32,32,32),(1,64,64,16),(1,96,80,16),
            (2,112,96,16),(2,128,128,16),(2,144,144,16),(1,176,160,8),
            (1,184,168,0),(1,184,168,8)];
        let got=contiguous_copies(input,|a,b|a==b).collect::<Vec<_>>();
        assert_eq!(got,vec![(1,0,0,80),(1,96,80,16),(2,112,96,16),
            (2,128,128,32),(1,176,160,16)]);
        let expand=|p:&[(u32,u64,u64,u64)]|p.iter().flat_map(|&(r,s,d,n)|
            (0..n).map(move |i|(r,s+i,d+i))).collect::<Vec<_>>();
        assert_eq!(expand(&input),expand(&got));
        assert_eq!(contiguous_copies([(1,u64::MAX-3,0,3),(1,u64::MAX,3,1)],|a,b|a==b).count(),2);
    }
    #[test] fn contiguous_readback_reduces_small_copy_batches(){
        let pieces=(0..320u64).map(|i|(i/8,i*4096,i*4096,4096)).collect::<Vec<_>>();
        let runs=contiguous_copies(pieces.iter().copied(),|a,b|a==b).collect::<Vec<_>>();
        assert_eq!(runs.len(),40);
        assert_eq!(runs.iter().map(|r|r.3).sum::<u64>(),320*4096);
    }
    #[test] fn dirty_snapshot_invalidates_on_every_epoch_change(){
        let a=Epoch{writes:7,mapping:9,journal:11};
        assert!(a.valid(a));
        assert!(!a.valid(Epoch{writes:8,..a}));
        assert!(!a.valid(Epoch{mapping:10,..a}));
        assert!(!a.valid(Epoch{journal:12,..a}));
        assert!(!Epoch{journal:0,..a}.valid(Epoch{journal:0,..a}));
    }
    #[test] fn descriptor_delta_matches_oracle_for_partial_and_unaligned_inputs(){
        for step in [8,16,32,64] {
            for n in [0,1,5,17,65,2049] {
                let mut old=vec![0u8; n*step+2];
                let mut new=old.clone();
                for i in 0..n { if i%7==0 || i%19==0 {new[1+i*step+i%step]=0xa5;} }
                let expected=(0..n).filter(|i|i%7==0||i%19==0).map(|i|i as u32+13).collect::<Vec<_>>();
                let mut got=vec![];
                changed_records(&mut old[1..],&new[1..],step,13,&mut got);
                assert_eq!(got,expected);assert_eq!(old,new);
                got.clear();changed_records(&mut old[1..],&new[1..],step,13,&mut got);assert!(got.is_empty());
            }
        }
    }
    #[test] fn scatter_merging_preserves_exact_pair_stream(){
        let input=[(0,3),(24,2),(48,1),(56,0),(56,2),(200,4),(32,1)];
        let got=scatter_packets(input).collect::<Vec<_>>();
        assert_eq!(got,vec![(0,5),(48,3),(200,4),(32,1)]);
        let expand=|p:&[(u64,u32)]|p.iter().flat_map(|&(a,n)|(0..n).map(move|i|a+u64::from(i)*8)).collect::<Vec<_>>();
        assert_eq!(expand(&input),expand(&got));
        assert_eq!(scatter_packets([(u64::from(u32::MAX)-7,1),(u64::from(u32::MAX)+1,1)]).count(),2);
    }
}
