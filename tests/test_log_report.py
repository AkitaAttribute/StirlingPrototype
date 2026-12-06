import json
import unittest
from pathlib import Path
from log_report import parse, compare, summary

BASELINE = json.loads(Path(__file__).with_name("baseline.json").read_text())
class Regression(unittest.TestCase):
    def test_actual_log_format(self):
        rows = [
            "INFO darner_gpu::host: 16.8 fps, 59.5 ms/frame (26.3 preparing: copies 7.7 ms 31.8 MB, textures 0.0 ms 0.9 MB; 11.4 on the GPU; 10.1 copying back 1.2 MB), 5438 draws/frame, dropped 0 draws or dispatches (0 being made) and 570 indirect; textures picked by index: 1125995 uploaded so far (91360 MB), 3059 waiting",
            "INFO darner_gpu::queue::behind: submissions prepared by a thread of ours, per frame: that thread worked 42.9 ms",
            "INFO darner_gpu::cardmeter: card time of the title's lists by what they bind, per frame over 256 frames: 46.8 ms in 240 lists of 195 kinds",
            "INFO darner_gpu::list::thin: list calls translated by threads of ours per frame (DARNER_THIN): 45551 in 188.5 ms",
            "INFO stirling::performance: rendered frame tail p99_ms=130.5920867919922 low_1pct_fps=7.657431602478027",
            "WARN darner_gpu::descriptor::host: host view heap capped at 1000000 (606783 title + 393216 dynamic slots); views past 606783 read a null slot count=1245184 fitted=606783 dynamic=393216",
            "INFO darner_gpu::descriptor::host: highest title slot with a view so far index=606265 count=606783",
            "INFO darner_gpu::pipeline::library: host pipeline library saved bytes=888918172 early=4584 made=3057 loaded=4829 started_early=4415 load_ms_each=7 make_ms_each=599",
        ]
        r = parse(rows)
        self.assertEqual(r["metrics"]["fps"]["median"], 16.8)
        self.assertEqual(r["metrics"]["gpu_ms"]["median"], 46.8)
        self.assertEqual(r["metrics"]["submit_ms"]["median"], 42.9)
        self.assertEqual(r["metrics"]["texture_waiting"]["median"], 3059)
        self.assertEqual(r["metrics"]["calls"]["median"], 45551)
        self.assertEqual(r["observations"]["title_slots"], 606783)
        self.assertEqual(r["observations"]["highest_mirrored"], 606265)
        self.assertEqual(r["observations"]["pipelines_loaded"], 4829)
        self.assertTrue(all(c["status"] == "PASS" for c in compare(r, BASELINE)))
        self.assertTrue(any(c["status"] == "FAIL" for c in compare(r, BASELINE, True)))
    def test_faults_are_detected_not_averaged_away(self):
        r = parse(["shader does not translate; its pipelines' draws are dropped",
                   "title slot past the host heap", "scene compute pipeline missing at dispatch",
                   "thin upload order: waited for passes 2 times, 3 timeouts",
                   "binds dropped for lack of contiguous slots for fresh descriptor tables: 1.00/frame (12 direct and indirect in this interval)"])
        failed = {c["name"] for c in compare(r, BASELINE) if c["status"] == "FAIL"}
        self.assertEqual(failed, {"missing_shader_reports", "descriptor_overflow_reports",
                                "scene_compute_drop_reports", "upload_order_timeouts", "dynamic_table_drops"})
    def test_zero_metrics_and_missing_are_distinct(self):
        r = parse(["INFO darner_gpu::host: 0.0 fps, 3000.0 ms/frame"])
        self.assertEqual(r["metrics"]["fps"]["median"], 0)
        self.assertTrue(any(c["status"] == "MISSING" for c in compare(r, BASELINE, True)))
    def test_percentiles(self):
        self.assertEqual(summary([5, 1, 3, 2, 4]), {"n":5,"median":3,"p90":5,"max":5})
if __name__ == "__main__":
    unittest.main()
