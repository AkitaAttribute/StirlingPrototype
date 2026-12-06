const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

pub(crate) fn transfer_budget_with_headroom(
    requested: u64, pressure: bool, critical: bool, limited: bool, staging: u64,
    physical: Option<u64>, commit: Option<u64>,
) -> u64 {
    if requested == 0 { return 0; }
    if critical { return requested.min(16 * MIB); }
    let free = physical.unwrap_or(2 * GIB).saturating_sub(GIB)
        .min(commit.unwrap_or(4 * GIB).saturating_sub(GIB));
    let ceiling = if limited { 512 * MIB } else { GIB };
    let proportional = free / if pressure { 16 } else { 4 };
    let excess = staging.saturating_sub(free / 2);
    let allowance = proportional.saturating_sub(excess / 16).max(16 * MIB);
    requested.min(ceiling).min(allowance)
}

pub(crate) fn coalesced_runs(runs: &[(usize, u64, usize)]) -> impl Iterator<Item = (usize, u64, usize)> + '_ {
    let mut iter = runs.iter().copied().filter(|r| r.2 != 0).peekable();
    std::iter::from_fn(move || {
        let (dst, src, mut len) = iter.next()?;
        while let Some(&(d,s,n)) = iter.peek() {
            if dst.checked_add(len) != Some(d) || src.checked_add(len as u64) != Some(s) { break; }
            let Some(joined) = len.checked_add(n) else { break };
            if dst.checked_add(joined).is_none() || src.checked_add(joined as u64).is_none() { break; }
            len = joined;
            let _ = iter.next();
        }
        Some((dst,src,len))
    })
}

pub(crate) fn frame_tail(sorted_ms: &[f32]) -> Option<(f32, f32)> {
    if sorted_ms.len() < 2 { return None; }
    let count = sorted_ms.len().div_ceil(100);
    let tail = &sorted_ms[sorted_ms.len() - count..];
    let p99 = sorted_ms[((sorted_ms.len() - 1) as f64 * 0.99).round() as usize];
    let total = tail.iter().map(|&ms| f64::from(ms)).sum::<f64>();
    if !total.is_finite() || total <= 0.0 || !p99.is_finite() || p99 <= 0.0 { return None; }
    Some((p99, (1000.0 * count as f64 / total) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_tail_uses_slowest_one_percent() {
        let mut ms = vec![10.0; 200];
        ms[198] = 40.0;
        ms[199] = 60.0;
        assert_eq!(frame_tail(&ms), Some((10.0, 20.0)));
        assert_eq!(frame_tail(&[20.0; 100]), Some((20.0, 50.0)));
        assert_eq!(frame_tail(&[0.0, 0.0]), None);
        assert_eq!(frame_tail(&[]), None);
        assert_eq!(frame_tail(&[10.0]), None);
    }
    #[test]
    fn measured_headroom_controls_streaming() {
        let demand = 410*MIB;
        for limited in [false,true] {
            for staging in [0,GIB,2*GIB,4*GIB] {
                assert_eq!(transfer_budget_with_headroom(demand,false,false,limited,staging,Some(16*GIB),Some(20*GIB)),demand);
                let normal=transfer_budget_with_headroom(demand,false,false,limited,staging,Some(3*GIB),Some(4*GIB));
                let pressure=transfer_budget_with_headroom(demand,true,false,limited,staging,Some(3*GIB),Some(4*GIB));
                let critical=transfer_budget_with_headroom(demand,true,true,limited,staging,Some(3*GIB),Some(4*GIB));
                assert!(critical <= pressure && pressure <= normal && normal <= demand);
            }
        }
        assert_eq!(transfer_budget_with_headroom(0,true,true,true,u64::MAX,None,None),0);
        assert_eq!(transfer_budget_with_headroom(1,true,true,true,u64::MAX,None,None),1);
    }
    #[test]
    fn admission_monotonic_and_recovers() {
        for limited in [false,true] {
            for pressure in [false,true] {
                for free in [0,GIB,2*GIB,4*GIB,16*GIB,u64::MAX] {
                    let mut previous=u64::MAX;
                    for staging in [0,GIB/2,GIB,2*GIB,4*GIB,u64::MAX] {
                        let got=transfer_budget_with_headroom(410*MIB,pressure,false,limited,staging,Some(free),Some(free));
                        assert!(got <= previous && got <= 410*MIB && got >= 16*MIB);
                        previous=got;
                    }
                }
            }
        }
        let low=transfer_budget_with_headroom(410*MIB,true,false,true,2*GIB,Some(GIB),Some(GIB));
        let high=transfer_budget_with_headroom(410*MIB,false,false,true,2*GIB,Some(16*GIB),Some(16*GIB));
        assert!(high>low);
    }
    #[test]
    fn coalescing_preserves_gaps_order_and_overflow() {
        let runs=[(0,64,16),(16,80,16),(32,112,16),(48,128,16),(0,64,4),(4,68,0),(4,68,4)];
        assert_eq!(coalesced_runs(&runs).collect::<Vec<_>>(),[(0,64,32),(32,112,32),(0,64,8)]);
        assert_eq!(coalesced_runs(&[(usize::MAX-7,0,8),(0,8,4)]).count(),2);
        assert_eq!(coalesced_runs(&[(0,u64::MAX-7,8),(8,0,4)]).count(),2);
    }
    #[test]
    fn observed_streaming_fragments_are_byte_exact() {
        for mib in [49usize,84,410] {
            let size=mib*1024*1024;
            let runs:Vec<_>=(0..size).step_by(65536).map(|at|(at,at as u64,65536)).collect();
            let joined:Vec<_>=coalesced_runs(&runs).collect();
            assert_eq!(joined,[(0,0,size)]);
            let fragmented:Vec<_>=runs.iter().map(|&(d,s,n)|(d*2,s,n)).collect();
            assert_eq!(coalesced_runs(&fragmented).collect::<Vec<_>>(),fragmented);
            println!("copy_batch demand_mib={mib} before={} after={}",runs.len(),joined.len());
        }
    }
}
