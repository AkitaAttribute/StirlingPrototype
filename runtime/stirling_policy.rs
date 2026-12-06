const MIB: u64 = 1 << 20;

pub(crate) fn transfer_budget(requested: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        return requested.min(16 * MIB);
    }
    let ceiling = if pressure || (limited && staging >= 1024 * MIB) { 64 * MIB } else { requested };
    let high_water = if limited { 512 * MIB } else { 1024 * MIB };
    let low_water = high_water / 2;
    let floor = 16 * MIB;
    let headroom = high_water.saturating_sub(staging);
    let paced = if staging <= low_water { ceiling } else { headroom.max(floor) };
    requested.min(ceiling).min(paced)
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
    fn empty_queue_preserves_demand() {
        assert_eq!(transfer_budget(128 * MIB, false, false, false, 0), 128 * MIB);
    }
    #[test]
    fn pressure_and_critical_are_bounded() {
        assert_eq!(transfer_budget(128 * MIB, true, false, false, 0), 64 * MIB);
        assert_eq!(transfer_budget(128 * MIB, false, true, false, 0), 16 * MIB);
    }
    #[test]
    fn pacing_is_monotonic_and_never_exceeds_request() {
        for limited in [false, true] {
            for pressure in [false, true] {
                let mut last = u64::MAX;
                for n in 0..2048 {
                    let next = transfer_budget(256 * MIB, pressure, false, limited, n * MIB);
                    assert!(next <= last && next <= 256 * MIB);
                    last = next;
                }
            }
        }
        assert_eq!(transfer_budget(0, false, false, false, u64::MAX), 0);
        assert_eq!(transfer_budget(1, false, false, true, u64::MAX), 1);
    }
    #[test]
    fn observed_transfer_bursts_and_pressure_recovery() {
        for demand in [49, 84, 410] {
            let requested = demand * MIB;
            for limited in [false, true] {
                for staging in [0, 128, 256, 512, 768, 1024, 2048] {
                    let ordinary = transfer_budget(requested, false, false, limited, staging * MIB);
                    let pressure = transfer_budget(requested, true, false, limited, staging * MIB);
                    let critical = transfer_budget(requested, true, true, limited, staging * MIB);
                    assert!(ordinary <= requested && pressure <= ordinary && critical <= pressure);
                    assert!(critical <= 16 * MIB && pressure <= 64 * MIB);
                    assert!(ordinary >= 16 * MIB && pressure >= 16 * MIB && critical == 16 * MIB);
                    println!("transfer_policy demand_mib={demand} limited={limited} staging_mib={staging} ordinary_mib={} pressure_mib={} critical_mib={}",ordinary/MIB,pressure/MIB,critical/MIB);
                }
                assert_eq!(transfer_budget(requested, false, false, limited, 0),requested);
            }
        }
    }
    #[test]
    fn streaming_backlog_drains_after_pressure_recovery() {
        // Synthetic byte backlog, not a measured gameplay frame trace.
        for limited in [false, true] {
            for demand in [49u64, 84, 410] {
                let initial = demand * MIB * 8;
                let mut backlog = initial;
                let mut admitted = 0;
                for _ in 0..4 {
                    let n = transfer_budget(backlog, true, false, limited, 1024 * MIB);
                    assert!(n > 0 && n <= backlog);
                    backlog -= n;
                    admitted += n;
                }
                let pressure_admitted = admitted;
                let mut frames = 0;
                while backlog > 0 {
                    let n = transfer_budget(backlog, false, false, limited, 0);
                    assert!(n > 0 && n <= backlog);
                    backlog -= n;
                    admitted += n;
                    frames += 1;
                    assert!(frames <= 8, "streaming recovery stalls");
                }
                assert_eq!(admitted, initial);
                println!("streaming_backlog demand_mib={demand} limited={limited} pressure_admitted_mib={} recovery_steps={frames} total_mib={}",pressure_admitted/MIB,initial/MIB);
            }
        }
    }
    #[test]
    fn no_starvation_at_high_water() {
        assert_eq!(transfer_budget(128 * MIB, false, false, true, u64::MAX), 16 * MIB);
    }
}
