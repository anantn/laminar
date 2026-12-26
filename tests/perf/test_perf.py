#!/usr/bin/env python3
"""The verdicts of perf.py and size.py, on made-up numbers. Measures and builds nothing."""
import copy
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

sys.path.insert(0, str(Path(__file__).parent))
import perf
import size

GOOD = {"key_ms": 4, "key_late_ms": 7, "keys_missing": 0, "late_ms": 15, "late_worst_ms": 50, "sharp_ms": 40, "shown": .9, "stand_ms": 90,
        "looks": 65, "looks_worst": 55, "rest_looks": 99, "rest_exact": 1, "rest_current": 1, "mbps": 20, "peak_mbps": 25, "total_kb": 900, "still_kb_s": 0}


def rows(digest="a", only=None, **changed):
    """One build's results: every scene on every link, with `changed` in the scene `only`."""
    return [{"scene": s, "link": l, "seed": 1, "digest": digest} | GOOD | (changed if only in (None, s) else {}) for s in perf.SCENES for l in perf.LINKS]


def result(old, new):
    return {"base": "b" * 40, "new": "c" * 40, "seconds": 80, "rows": [old, new]}


def marks(r):
    return {(x["key"], x["scene"], c[2]) for x in perf.conclude(r)["readings"] for c in x["cells"].values() if c and c[2] != perf.SAME}


class Stream(unittest.TestCase):
    def test_a_download_recovers(self):
        data = b"header"
        script = f"https://example.com/codec/api/wels/\n{hashlib.sha256(data).hexdigest()} codec_api.h"
        with tempfile.TemporaryDirectory() as t, patch.object(perf, "WORK", Path(t)), patch.object(Path, "read_text", return_value=script):
            with patch("urllib.request.urlopen", side_effect=[OSError(), OSError(), io.BytesIO(data)]), patch("time.sleep") as sleep:
                self.assertEqual((perf.headers() / "wels/codec_api.h").read_bytes(), data)
                self.assertEqual(sleep.call_args_list, [call(2), call(10)])

    def test_the_same_packets_are_no_change(self):
        r = result(rows(), rows())
        self.assertIn("exactly the same", perf.report(r))
        self.assertEqual(perf.verdict(r), 0)

    def test_little_differences_dont_count(self):
        r = result(rows(), rows("b", key_ms=4.5, looks=64.2, mbps=20.5))
        self.assertIn("No difference that counts", perf.report(r))
        self.assertEqual(perf.verdict(r), 0)

    def test_parts_from_several_computers_make_one_result(self):
        whole = result(rows(), rows("b", key_ms=9))
        with tempfile.TemporaryDirectory() as t:
            files = []
            for link in perf.LINKS:
                part = whole | {"rows": [[r for r in half if r["link"] == link] for half in whole["rows"]]}
                files.append(Path(t, link))
                files[-1].write_text(json.dumps(part))
            self.assertEqual(marks(perf.join(files)), marks(whole))
            self.assertNotIn("Not measured", perf.report(perf.join(files)))
            self.assertIn("Not measured: 10 Mb/s", perf.report(perf.join(files[:2])))

    def test_without_an_old_build_the_new_one_must_still_work(self):
        r = result([], rows())
        self.assertIn("Nothing to compare with", perf.report(r))
        self.assertEqual(perf.verdict(r), 0)
        self.assertEqual(perf.verdict(result([], rows(keys_missing=1))), 2)

    def test_a_later_letter_is_worse(self):
        r = result(rows(), rows("b", key_ms=9))
        self.assertIn("🔴 4.0 → 9.0", perf.report(r))
        self.assertEqual(perf.verdict(r), 1)

    def test_one_scene_is_enough(self):
        self.assertEqual(marks(result(rows(), rows("b", only="window", looks=60))), {("looks", "window", "worse")})

    def test_less_data_doesnt_pay_for_a_worse_picture(self):
        got = marks(result(rows(), rows("b", only="film", looks=60, mbps=10)))
        self.assertEqual(got, {("looks", "film", "worse"), ("mbps", "film", "price")})
        self.assertEqual(marks(result(rows(), rows("b", only="film", mbps=10))), {("mbps", "film", "better")})

    def test_a_few_bad_pictures_are_worse_too(self):
        self.assertEqual(marks(result(rows(), rows("b", only="film", looks_worst=51, mbps=18))), {("looks_worst", "film", "worse"), ("mbps", "film", "price")})

    def test_a_better_picture_may_cost_data_at_a_fair_price(self):
        self.assertEqual(marks(result(rows(), rows("b", only="film", looks=70, mbps=30))), {("looks", "film", "better"), ("mbps", "film", "price")})
        self.assertEqual(marks(result(rows(), rows("b", only="film", looks=67, mbps=60))), {("looks", "film", "better"), ("mbps", "film", "worse")})

    def test_only_much_more_work_counts(self):
        for ms, mark, code in ((1.1, "host 1.00 → 1.10 ms", 0), (1.4, "host 🔴 1.00 → 1.40 ms", 1), (.7, "host 🟢 1.00 → 0.70 ms", 0)):
            r = result(rows(), rows()) | {"work": [{"send_ms": 1, "receive_ms": 3}, {"send_ms": ms, "receive_ms": 3}]}
            self.assertIn(mark, perf.report(r))
            self.assertEqual(perf.verdict(r), code)

    def test_what_breaks(self):
        for changed in ({"keys_missing": 2}, {"rest_current": .5}, {"stand_ms": 1500}):
            r = result(rows(), rows("b", only="scroll", **changed))
            self.assertIn("Something broke", perf.report(r))
            self.assertEqual(perf.verdict(r), 2)
            # It did so before.
            self.assertNotEqual(perf.verdict(result(r["rows"][1], r["rows"][1])), 2)
        # But one fault doesn't hide another in the same place.
        both = result(rows(only="scroll", rest_current=.5), rows("b", only="scroll", rest_current=.5, stand_ms=1500))
        self.assertEqual(perf.verdict(both), 2)
        self.assertNotIn("old picture", perf.report(both).split("|")[0])
        ended = rows("b")
        ended[4] = {"scene": ended[4]["scene"], "link": ended[4]["link"], "seed": 1, "failed": "@somebody look at https://example.com"}
        r = result(rows(), ended)
        self.assertEqual(perf.verdict(r), 2)
        self.assertNotIn("example.com", perf.report(r))

    def test_a_result_brings_no_words_into_the_comment(self):
        evil = "<a href='https://example.com'>"
        for spoil in ({"scene": evil}, {"link": evil}, {"looks": evil}, {"keys_missing": evil}, {"seed": evil, "keys_missing": 1}):
            bad = copy.deepcopy(rows("b"))
            bad[0] |= spoil
            try:
                self.assertNotIn("example.com", perf.report(result(rows(), bad)))
            except (KeyError, TypeError, ValueError):
                pass  # Then there is no comment.
        self.assertNotIn("example.com", perf.report(result(rows(), rows()) | {"new": evil}))

    def test_the_engines_files_are_all_there(self):
        for path in (*perf.MEASURED, *perf.TOOLS):
            self.assertTrue((perf.ROOT / path).exists(), path)
        self.assertTrue(perf.same("HEAD", "HEAD"))


class Size(unittest.TestCase):
    def test_the_apps_files_are_all_there(self):
        sources = size.apple_files()
        for name, (_, _, paths) in size.APPLE.items():
            for path in (*size.CORE, *size.SHARED, *paths, *sources[name]):
                self.assertTrue((size.ROOT / path).exists(), path)
            self.assertEqual("clients/apple/TV.swift" in sources[name], name == "tv")
            self.assertEqual("clients/apple/TouchInput.swift" in sources[name], name == "iphone")
            self.assertEqual("hosts/mac/Host.swift" in sources[name], name == "mac")

    def test_which_apps_need_measuring(self):
        for path, apps in (("docs/notes.md", []), ("core/engine/src/lib.rs", list(size.APPLE)), ("core/README.md", []),
                           ("corelib/a", []), ("clients/apple/MacInput.swift", ["mac"]), ("clients/apple/emulation/Driver.swift", []),
                           ("clients/apple/Assets.xcassets/icon.png", ["iphone"]), ("clients/apple/TVAssets.xcassets/icon.png", ["tv"])):
            self.assertEqual([n for n, yes in size.touched([path]).items() if yes], apps, path)

    def test_the_first_commit_and_an_empty_change(self):
        command = [sys.executable, size.__file__, "--touched"]
        self.assertEqual(subprocess.check_output([*command, "no-such-base"], text=True), "mac=true\niphone=true\ntv=true\n")
        bad = subprocess.run([*command, "HEAD", "no-such-new"], capture_output=True)
        self.assertNotEqual(bad.returncode, 0)
        self.assertEqual(bad.stdout, b"")
        with tempfile.TemporaryDirectory() as t:
            self.assertEqual(subprocess.check_output([*command, "HEAD", "--out", t], text=True), "mac=false\niphone=false\ntv=false\n")
            got = size.table(*size.join([t]))
            self.assertIn("the Mac app, the iPhone and iPad app and the Apple TV app", got)
            self.assertNotIn("of 0", got)

    def test_what_counts(self):
        a = {"laminar": [4_000_000, 1_500_000]}
        for step, mark in ((0, ""), (10_000, ""), (30_000, "🔴"), (-30_000, "🟢")):
            self.assertEqual(size.judge(a, {"laminar": [4_000_000 + step, 1_500_000]}), mark)
        self.assertEqual(size.judge({"x": [200_000_000, 0]}, {"x": [200_500_000, 0]}), "")
        self.assertEqual(size.judge(a, None), "🔴")

    def test_the_table(self):
        got = size.table({"linux-host": [{"laminar": [4_000_000, 1_500_000]}, {"laminar": [5_000_000, 1_900_000]}], "web": [{"a": [5000, 100]}] * 2})
        self.assertIn("| 🔴 Linux host | 5.00 MB (+1.00 MB, +25.0%) | 1.90 MB (+400 kB, +26.7%) |", got)
        self.assertIn("The others", got)

    def test_results_of_several_computers_are_joined(self):
        with tempfile.TemporaryDirectory() as t:
            for i, (n, r) in enumerate({"web": [{"a": [1, 1]}] * 2, "evil": [{"a": [1, 1]}] * 2}.items()):
                (Path(t) / str(i)).mkdir()
                (Path(t) / str(i) / "size.json").write_text(json.dumps({n: r}))
            result, unchanged = size.join([t])
            self.assertEqual(list(result), ["web"])
            self.assertEqual(size.table(result, unchanged), size.table(result))
            Path(t, "unchanged.json").write_text('{"mac": true}')
            self.assertEqual(size.join([t]), (result, set()))
            Path(t, "0/unchanged.json").write_text('["mac", "iphone", "web", "evil", {}]')
            Path(t, "1/unchanged.json").write_text('["tv"]')
            Path(t, "size.json").write_text('{"iphone": [null, null]}')
            got = size.table(*size.join([t]))
            self.assertIn("skipped the Mac app and the Apple TV app because", got)
            self.assertNotIn("evil", got)


if __name__ == "__main__":
    unittest.main()
