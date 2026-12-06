import unittest
from bench_report import parse
class BenchReport(unittest.TestCase):
    def test_warmup_and_groups(self):
        rows=parse(["memory_bench=x commands=8 iteration=0 candidate_ms=100",
                    "memory_bench=x commands=8 iteration=1 candidate_ms=2",
                    "memory_bench=x commands=8 iteration=2 candidate_ms=4",
                    "scenario=x copy_mode=bulk iteration=2 warmup=1 record_ms=99",
                    "scenario=x copy_mode=bulk iteration=4 warmup=0 record_ms=3"])
        self.assertEqual(len(rows),2)
        self.assertEqual(rows[0]["median_ms"],3)
        self.assertEqual(rows[0]["samples"],2)
    def test_unavailable(self):
        self.assertEqual(parse(["scenario=x iteration=2 gpu_ms=-1"]),[])
if __name__=="__main__":
    unittest.main()
