import unittest
from replay_compare import metrics, verdict
class ReplayComparison(unittest.TestCase):
    def test_warm_median_excludes_first(self):
        r = metrics("a frame: 12.00 ms on the card (median of 4)\n  loops, ms: 80.00 10.00 11.00 12.00\n  picture: the same bytes as presented\n  note: test\n")
        self.assertEqual(r["median_warm_ms"],11)
        self.assertTrue(r["exact_picture"])
        self.assertEqual(verdict(r,r)["status"],"REVIEW")
    def test_picture_and_performance_regression(self):
        a = metrics("  loops, ms: 40.00 10.00 10.00\n  picture: differs from the presented one, PSNR 43.0 dB\n")
        b = metrics("  loops, ms: 40.00 12.00 13.00\n  picture: differs from the presented one, PSNR 20.0 dB\n")
        self.assertEqual(len(verdict(a,b)["reasons"]),2)
    def test_missing_picture_is_not_pass(self):
        r=metrics("  loops, ms: 30.00 10.00 10.00\n")
        self.assertEqual(verdict(r,r)["status"],"FAIL")
    def test_invalid_timing(self):
        with self.assertRaises(ValueError):
            metrics("  loops, ms: 0.00 0.00 0.00\n")
if __name__=="__main__":
    unittest.main()
