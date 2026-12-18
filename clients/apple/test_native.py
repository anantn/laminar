import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
    from emulation import native
except ModuleNotFoundError as error:
    if error.name not in ("numpy", "cv2"):
        raise
    raise unittest.SkipTest("Native replay tests require the emulation environment") from error


class NativeTests(unittest.TestCase):
    def test_handoff_waits_for_post_restore_capture(self):
        shown = np.array([17.4, 19.01, 19.2, 19.5])
        capture = np.array([17.3, 17.3, 18.9, 19.1])
        self.assertEqual(native.handoff_recovery_ms(shown, capture), 500)
        self.assertIsNone(native.handoff_recovery_ms(shown[:-1], capture[:-1]))

    def test_seam_uses_signed_source_step_in_both_directions(self):
        src = np.full((128, 128, 3), 40, np.uint8)
        src[:, 64:, 0] -= 3
        self.assertEqual(native.seams(src, src + 5)["peak"], 0)
        dst = src.copy()
        dst[:, 64:, 0] += 6
        for axis in (0, 1):
            result = native.seams(src.swapaxes(0, axis), dst.swapaxes(0, axis))
            self.assertEqual((result["p95"], result["mixed"], result["mean"]), (6, 2, 3))

    def test_colour_edges_and_exactness(self):
        # Chroma-only change at approximately equal luma.
        a = np.zeros((5, 8, 3), np.uint8)
        a[:, :4] = (255, 0, 0)
        a[:, 4:] = (0, 49, 0)
        self.assertEqual(native.text_quality(a, a), {"edge_retention": 1, "rgb_psnr_db": "inf"})
        self.assertEqual(native.text_quality(a, a[:, ::-1].copy())["edge_retention"], 0)
        a[:] = 0
        a[2, 0, 1] = 1
        self.assertEqual(native.exact(a), 39 / 40)

    def test_static_tile_and_intervening_change(self):
        src = np.zeros((3, 66, 64, 4), np.uint8)
        src[1, 0, 0, 0] = 1  # First tile changes back before the next display.
        dst = np.zeros_like(src)
        dst[1, :, :, 1] = 1
        dst[2, :, :, 3] = 255  # Alpha does not count.
        with tempfile.TemporaryDirectory() as folder:
            rates, audit = native.audit_frames(Path(folder), src, dst, [0, 2, 2], [0, 1, 2], [0, 1, 1])
        self.assertEqual(rates.tolist(), [1, 0, 1])
        self.assertEqual(audit, {"static_tile_checks": 3, "monotonicity_violations": 1})

    def test_settle_hold_and_miss(self):
        ref = np.zeros((430, 740, 3), np.uint8)
        ref[:, 400:] = 255
        dst = np.zeros((3, 430, 740, 4), np.uint8)
        dst[1:, :, :, :3] = ref
        dst[1, 0, 0, 0] = 1
        shown = np.array([1, 2.125, 3])
        with tempfile.TemporaryDirectory() as folder:
            def settle(start, end):
                return native.settle(Path(folder), "test", "typing", start, end,
                                     ref, dst, shown)["time_to_exact_ms"]
            self.assertEqual(settle(2, 2.5), {"focus": 125, "text": 125, "viewport": None})
            self.assertEqual(settle(2.5, 4), {"focus": 0, "text": 0, "viewport": 500})

    def test_codec_change_counts_even_if_not_displayed(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "ledger.csv").write_text("frame,2000000000,1,0,key,5000\n")
            log = root / "host.err"
            log.write_text("codec,1,1920,1080,30,1000000,0\n")
            self.assertTrue(native.codec_stats(root, 1)["one_resolution"])
            log.write_text(log.read_text() + "codec,2,960,540,30,1000000,0\n")
            stats = native.codec_stats(root, 1)
            self.assertFalse(stats["one_resolution"])
            self.assertEqual(stats["keyframes_s"], [1])
