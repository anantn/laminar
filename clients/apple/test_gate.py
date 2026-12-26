import copy
import json
import os
from pathlib import Path
import unittest

from emulation.gate import metrics, regressions, targets


class GateTests(unittest.TestCase):
    def test_no_regression_or_missing_work(self):
        events = {k: {"time_to_exact_ms": dict(focus=100, text=200, viewport=None)}
                  for k in ("scroll", "swap1", "swap2", "swap3")}
        events["desktop"] = {"seams": {"p95": 1}, "final_exact_fraction": {"viewport": 1}}
        score = dict(native=dict(events=events, exact_first_echoes=36, monotonicity_violations=0,
                                 coded_resolutions=["1920x1080"], keyframes_s=[0]),
                     typing_ms=[90, 120, 180], keys_sent=36, keys_measured=36, gap_ms=[33, 40, 50],
                     stalls=0, ghosts=0, missing=0, mean_mbps=.4, median_mbps=.15, idle_kbps=9,
                     swaps=[dict(coherent=120)] * 3)
        baseline = metrics(score)
        adapted = copy.deepcopy(score)
        adapted["native"]["coded_resolutions"].append("960x540")
        self.assertFalse(regressions(adapted, baseline))
        self.assertFalse(targets(adapted, "cell-fit80-1"))
        adapted["native"].update(handoff_gap_ms=1900, handoff_recovery_ms=500)
        self.assertFalse(targets(adapted, "handoff-1"))
        for delay in (501, None):
            adapted["native"]["handoff_recovery_ms"] = delay
            self.assertTrue(targets(adapted, "handoff-1"))
        self.assertFalse(regressions(score, baseline))
        for key in ("stalls", "mean_mbps", "median_mbps", "ghosts", "idle_kbps", "missing"):
            self.assertTrue(regressions(dict(score, **{key: score[key] + .01}), baseline))
        self.assertTrue(regressions(dict(score, keys_sent=35), baseline))
        self.assertTrue(regressions(dict(score, gap_ms=[33, 40.01, 50]), baseline))
        seam = copy.deepcopy(score)
        seam["native"]["events"]["desktop"]["seams"]["p95"] = 1.1
        self.assertTrue(regressions(seam, baseline))
        self.assertFalse(targets(score, "cell-fit80-1"))
        self.assertTrue(targets(dict(score, mean_mbps=.41), "cell-fit80-1"))
        loaded = copy.deepcopy(score)
        loaded.update(pointer_samples=100, drag_samples=100, direct_px=[10, 20, 25])
        busy = dict(cpu_workers=os.cpu_count() or 2, compiled_units=10000,
                    gpu_passes=1000, background_fps=8, source_fps=30)
        loaded["native"]["busy"] = busy
        self.assertFalse(targets(loaded, "busy-1"))
        for key, bad in (("background_fps", 0), ("background_fps", 30),
                         ("cpu_workers", 0), ("compiled_units", 0), ("gpu_passes", 0)):
            loaded["native"]["busy"] = dict(busy, **{key: bad})
            self.assertTrue(targets(loaded, "busy-1"))
        loaded["native"]["busy"] = busy
        loaded["native"]["events"]["desktop"]["seams"]["p95"] = 7.11
        self.assertTrue(targets(loaded, "busy-1"))
        missing = copy.deepcopy(score)
        missing["native"]["events"]["scroll"]["time_to_exact_ms"]["text"] = None
        self.assertTrue(regressions(missing, baseline))
        stored = json.loads((Path(__file__).parent / "emulation/baseline.json").read_text())
        self.assertEqual(len(stored), 7)
        for reference in stored.values():
            self.assertLessEqual(baseline.keys(), reference.keys())
