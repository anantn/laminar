import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class Header(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cbindgen"), "needs cbindgen")
    def test_live_h_matches_the_crate(self):
        run = subprocess.run(
            ["bash", ROOT / "tools/header.sh", "--check"], capture_output=True, text=True
        )
        self.assertEqual(run.returncode, 0, run.stderr)


if __name__ == "__main__":
    unittest.main()
