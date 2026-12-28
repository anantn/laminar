"""One version in every app (version.sh), and 0.10 comes after 0.9, not before 0.2."""
import os
import pty
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ORDER = ["0.1.0", "0.9", "0.10", "0.11", "0.99", "1.0", "1.1", "1.9", "1.10", "1.99"]


def version(root, *words):
    return subprocess.run(["bash", root / "tools/version.sh", *words], capture_output=True, text=True)


class Version(unittest.TestCase):
    def test_all_files_agree(self):
        self.assertEqual(version(ROOT, "check").stderr, "")
        toml, lock = (ROOT / "Cargo.toml").read_text(), (ROOT / "Cargo.lock").read_text()
        for member in re.findall(r'"([^"]+)"', re.search(r"^members = \[(.*?)\]", toml, re.M | re.S)[1]):
            name = re.search(r'^name = "(.*)"', (ROOT / member / "Cargo.toml").read_text(), re.M)[1]
            self.assertIn(f'name = "{name}"\nversion = "{version(ROOT).stdout.strip()}.0"', lock, "version.sh doesn't know this package")

    def test_one_command_changes_them_all(self):
        script = (ROOT / "tools/version.sh").read_text()
        files = ["tools/version.sh", "Cargo.lock", *dict.fromkeys(re.findall(r"^([\w/.]+)\|", script, re.M))]
        self.assertGreater(len(files), 5)
        with tempfile.TemporaryDirectory() as scratch:
            copy = Path(scratch)
            for f in files:
                (copy / f).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(ROOT / f, copy / f)
            now = version(copy).stdout.strip()
            major, minor = map(int, now.split("."))
            for new in (f"{major}.{minor + 1}", f"{major + 1}.0", f"{major + 1}.10"):
                before = {f: (copy / f).read_text() for f in files}
                self.assertEqual(version(copy, new).stderr, "")
                self.assertEqual(version(copy).stdout.strip(), new)
                self.assertEqual([f for f in files[1:] if (copy / f).read_text() == before[f]], [])
            for wrong in (now, f"{major + 1}.9", "3", "2.01", "2.0.1", "v2.0"):
                self.assertEqual(version(copy, wrong).returncode, 2, wrong)
            for f in files[1:]:  # One that somebody changed by hand.
                kept = (copy / f).read_text()
                (copy / f).write_text(kept.replace(f"{major + 1}.10", "7.7").replace(f"{major + 1},10", "7,7"))
                self.assertEqual(version(copy, "check").returncode, 1, f)
                (copy / f).write_text(kept)

    def test_linux_package_forwards_dictation(self):
        with tempfile.TemporaryDirectory() as scratch:
            host = Path(scratch) / "laminar-host"
            host.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n')
            host.chmod(0o755)
            wrapper = ROOT / "hosts/linux/package/laminar"
            env = {"HOME": scratch, "LAMINAR_LIB": scratch}
            self.assertIn("--dictation", subprocess.check_output(["sh", wrapper, "--help"], env=env, text=True))
            for args in ([], ["on"], ["off"], ["remove"]):
                words = ["--dictation", *args]
                got = subprocess.check_output(["sh", wrapper, *words], env=env, text=True)
                self.assertEqual(got.splitlines(), words)

    def test_linux_package_tells_newer_from_older(self):
        with tempfile.TemporaryDirectory() as scratch:
            there = Path(scratch)
            (there / "curl").write_text('#!/bin/sh\necho "<sparkle:shortVersionString>$NEW</sparkle:shortVersionString>"\n')
            (there / "curl").chmod(0o755)
            asks = "newer() {" + (ROOT / "hosts/linux/package/laminar").read_text().split("newer() {")[1].split("\n}\n")[0] + "\n}\nnewer\n"
            for i, have in enumerate(ORDER):
                (there / "version").write_text(have + "\n")
                for j, new in enumerate(ORDER):
                    us, it = pty.openpty()  # It only speaks to a person.
                    subprocess.run(["sh", "-c", asks], stdout=it, check=True,
                                   env={"here": scratch, "NEW": new, "PATH": f"{scratch}:{os.environ['PATH']}"})
                    os.write(it, b".")
                    said = os.read(us, 1000).decode()
                    os.close(us), os.close(it)
                    self.assertEqual(f"Laminar {new} is available" in said, j > i, f"{have} here, {new} on the list")


if __name__ == "__main__":
    unittest.main()
