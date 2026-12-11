import unittest
from compare_critical_path import compare


class CriticalPathGate(unittest.TestCase):
    def setUp(self):
        self.base = dict(mode="true", samples=100, fps=12., mean_cpu_cores=13.,
                         draws_per_frame=5000.)
    def candidate(self, **kwargs):
        return dict(self.base, **kwargs)
    def test_cpu_reduction_without_speedup_fails(self):
        self.assertFalse(compare(self.base, self.candidate(mean_cpu_cores=6.), 16)["pass"])
    def test_speedup_with_budget_passes(self):
        self.assertTrue(compare(self.base, self.candidate(fps=14., mean_cpu_cores=13.), 16)["pass"])
    def test_excess_cpu_fails(self):
        self.assertFalse(compare(self.base, self.candidate(fps=14., mean_cpu_cores=15.), 16)["pass"])
    def test_mismatched_draws_mode_and_short_capture_fail(self):
        for diff in (dict(draws_per_frame=4000.), dict(mode="false"), dict(samples=10)):
            self.assertFalse(compare(self.base, self.candidate(fps=14., **diff), 16)["pass"])
    def test_invalid_telemetry_rejected(self):
        with self.assertRaises(ValueError):
            compare(self.base, self.candidate(fps=float("nan")), 16)


if __name__ == "__main__":
    unittest.main()
