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
pub(crate) fn scatter_packets(packets: impl IntoIterator<Item=(u64,u32)>) -> Vec<(u64,u32)> {
    let mut result:Vec<(u64,u32)>=Vec::new();
    for (at,words) in packets {
        if words==0 {continue;}
        if let Some((base,n))=result.last_mut() {
            if base.checked_add(u64::from(*n)*8)==Some(at) {
                if let Some(total)=n.checked_add(words) {
                    // The shader takes byte offsets as u32. Do not create an
                    // aggregate whose final pair crosses that address range.
                    if base.checked_add(u64::from(total)*8).is_some_and(|end| end <= u64::from(u32::MAX)+1) {
                        *n=total;continue;
                    }
                }
            }
        }
        result.push((at,words));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let got=scatter_packets(input);
        assert_eq!(got,vec![(0,5),(48,3),(200,4),(32,1)]);
        let expand=|p:&[(u64,u32)]|p.iter().flat_map(|&(a,n)|(0..n).map(move|i|a+u64::from(i)*8)).collect::<Vec<_>>();
        assert_eq!(expand(&input),expand(&got));
        assert_eq!(scatter_packets([(u64::from(u32::MAX)-7,1),(u64::from(u32::MAX)+1,1)]).len(),2);
    }
}
