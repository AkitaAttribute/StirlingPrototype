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

#[cfg(test)]
mod tests {
    use super::*;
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
    fn no_starvation_at_high_water() {
        assert_eq!(transfer_budget(128 * MIB, false, false, true, u64::MAX), 16 * MIB);
    }
}
