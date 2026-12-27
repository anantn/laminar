#!/usr/bin/env python3
"""What a change does to delay, smoothness, looks and data: the old build against the new, in one run.

    tests/perf/perf.py [BASE] [NEW]       BASE: where NEW left main. NEW: the files as they are now
    tests/perf/perf.py --out FOLDER ...   writes report.md and result.json there
    tests/perf/perf.py --read result.json the report again, from the numbers alone
    tests/perf/perf.py --spread           how far chance moves each number of one build

Seven scenes go over three connections, through the engine that both sides run in a session. The
pictures are really coded and decoded: on Linux by the host's own H.264 for computers without a
graphics card (install OpenH264: libopenh264-7 on Ubuntu 24.04), on a Mac by Apple's encoder.
Only the network and the clock are simulated. So the same build always gives the same numbers,
on any computer of a kind, and a difference comes from the change. What needs a real screen or
graphics card isn't in here: capture, the card's encoder, drawing on the viewer's screen.

Exit 0: nothing got worse, 1: something did, 2: something broke or gave no result.
"""
import argparse
import fcntl
import hashlib
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
import traceback
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORK = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "perf"
LINKS = {"lan": "Cable", "wifi": "Wi-Fi", "slow": "10 Mb/s"}
SCENES = {"typing": "typing", "pages": "new pages", "scroll": "scrolling", "drag": "a dragged window", "film": "video", "window": "video in a window", "game": "game"}
# How often each scene runs on a link. Only Wi-Fi has chance in it, and letters are quick to measure.
DRAWS = {"lan": 1, "wifi": 3, "slow": 2}
LETTERS = 12
# What the measuring program is made of. Both builds are measured by the new one.
TOOLS = ("tests/perf", "tests/harness", "tests/profiles")
# What it measures. With the same files here the numbers are the same, so nothing has to run.
MEASURED = ("core/engine", "core/net", "core/live/src/edit.rs", "core/live/include", "hosts/linux/openh264.h", "hosts/windows/software.h", "hosts/windows/units.rs", "vendor")
TEXT, MOTION = ("pages", "scroll", "drag"), ("film", "window", "game")
MOVING = ("scroll", "drag", *MOTION)
# Name, the scenes, the number, its unit, whether more is better, and the smallest difference
# that counts: a share of the old value, and at least so much. See --spread.
READINGS = (
    ("Typed letter until it can be read", ("typing",), "key_ms", "ms", False, .05, 1.0),
    ("Slowest typed letters", ("typing",), "key_late_ms", "ms", False, .15, 3.0),
    ("New page until it is sharp", ("pages",), "sharp_ms", "ms", False, .08, 4.0),
    ("Delay of a picture", MOVING, "late_ms", "ms", False, .08, 2.0),
    ("Delay of the slowest pictures", MOVING, "late_worst_ms", "ms", False, .15, 5.0),
    ("Pictures that arrive", MOVING, "shown", "%", True, 0, 4.0),
    ("Longest stop", MOVING, "stand_ms", "ms", False, .25, 15.0),
    ("Looks in motion", MOVING, "looks", "points", True, 0, 1.0),
    ("Looks in motion, the worst tenth", MOVING, "looks_worst", "points", True, 0, 2.0),
    ("Looks at rest", TEXT, "rest_looks", "points", True, 0, 1.5),
    ("Text at rest that is exact", ("typing", "scroll", "window"), "rest_exact", "%", True, 0, 0.5),
    ("Data", MOVING, "mbps", "Mb/s", False, .08, .1),
    ("Data at its peak", MOVING, "peak_mbps", "Mb/s", False, .25, 1.0),
    ("Data in all", ("typing", "pages"), "total_kb", "kB", False, .03, 10),
    ("Data of a still screen", ("scroll", "drag"), "still_kb_s", "kB/s", False, .1, .5),
)
BETTER, WORSE, SAME, PRICE = "better", "worse", "same", "price"
SIGN = {BETTER: "🟢", WORSE: "🔴", PRICE: "⚪"}


def git(*args, **kw):
    return subprocess.run(["git", "-C", ROOT, *args], check=True, capture_output=True, text=True, **kw).stdout.strip()


def files(rev, paths):
    """What identifies those paths in a commit, or in the files as they are now."""
    if rev:
        return git("ls-tree", "-r", rev, "--", *paths)
    names = git("ls-files", "-co", "--exclude-standard", "--", *paths).splitlines()
    names = sorted(n for n in names if (ROOT / n).is_file())
    sums = git("hash-object", "--stdin-paths", input="\n".join(names)).splitlines()
    return "\n".join(f"100644 blob {s}\t{n}" for s, n in zip(sums, names))


def packages(rev):
    """The outside crates that the measuring program is built from, with their versions."""
    import tomllib
    lock = tomllib.loads(git("show", f"{rev}:Cargo.lock") if rev else (ROOT / "Cargo.lock").read_text())
    by, seen, new = {}, set(), ["laminar-harness", "laminar-perf"]
    for p in lock["package"]:
        by.setdefault(p["name"], []).append(p)
    while new:
        name, *version = new.pop().split()
        for p in by.get(name, ()):
            if version and p["version"] != version[0] or (name, p["version"]) in seen:
                continue
            seen.add((name, p["version"]))
            new += p.get("dependencies", [])
    return repr(sorted(seen))


def rules(rev):
    """How everything is compiled: the workspace without its list of programs. None if it isn't there."""
    import tomllib
    try:
        whole = tomllib.loads(git("show", f"{rev}:Cargo.toml") if rev else (ROOT / "Cargo.toml").read_text())
    except subprocess.CalledProcessError:
        return None
    whole.get("workspace", {}).pop("members", None)
    return whole


def commit(name):
    try:
        return git("rev-parse", "--verify", f"{name}^{{commit}}")
    except subprocess.CalledProcessError:
        return None


def old_build(base):
    """None if there is no old build to be had: the first commit of all, or one that doesn't compile."""
    # If the change renamed something in the engine, the old build brings its own measuring program.
    for tools in (TOOLS, ()) if base else ():
        try:
            return build(tree(base, "base", tools), "base")
        except (subprocess.CalledProcessError, OSError) as e:
            print(f"The old build with {'the new' if tools else 'its own'} measuring program: {e}", file=sys.stderr)
    return None


def same(base, new):
    strip = lambda s: re.sub(r"^\d+", "", s, flags=re.M)
    if rules(base) != rules(new):
        return False
    return strip(files(base, MEASURED)) == strip(files(new, MEASURED)) and packages(base) == packages(new)


def headers():
    """OpenH264's interface, exactly as the Linux host's build takes it."""
    to = WORK / "openh264/wels"
    to.mkdir(parents=True, exist_ok=True)
    said = (ROOT / "hosts/linux/build.sh").read_text()
    source = re.search(r'https://\S+/codec/api/wels/', said)[0]
    for total, name in re.findall(r"^([0-9a-f]{64}) (codec_\w+\.h)$", said, re.M):
        f = to / name
        if not f.exists():
            for wait in (2, 10, 30, 0):
                try:
                    data = urllib.request.urlopen(source + name, timeout=60).read()
                    break
                except OSError:
                    if not wait:
                        raise
                    time.sleep(wait)
            f.write_bytes(data)
        if hashlib.sha256(f.read_bytes()).hexdigest() != total:
            f.unlink()
            sys.exit(f"{name} of OpenH264 isn't the one we know")
    return to.parent


def tree(rev, name, tools=TOOLS):
    """The files of a build, with the measuring program of the new one."""
    if not rev and name == "new":
        return ROOT
    to = WORK / name
    fresh = WORK / f"{name}.new"
    shutil.rmtree(fresh, ignore_errors=True)
    fresh.mkdir(parents=True)
    tar = subprocess.Popen(["git", "-C", ROOT, "archive", rev], stdout=subprocess.PIPE)
    subprocess.run(["tar", "-xf", "-", "-C", fresh], stdin=tar.stdout, check=True)
    if tar.wait():
        raise RuntimeError(f"no files of {rev}")
    for tool in tools:
        shutil.rmtree(fresh / tool, ignore_errors=True)
        for f in git("ls-files", "-co", "--exclude-standard", "--", tool).splitlines():
            if (ROOT / f).is_file():
                (fresh / f).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / f, fresh / f)
    toml = fresh / "Cargo.toml"
    if '"tests/perf"' not in toml.read_text():
        toml.write_text(re.sub(r'(members = \[)', r'\1"tests/perf", ', toml.read_text(), count=1))
    # Cargo goes by file times. A file that is the same as last time keeps its own.
    to.mkdir(exist_ok=True)
    subprocess.run(["rsync", "-rlpc", "--delete", f"{fresh}/", f"{to}/"], check=True)
    shutil.rmtree(fresh)
    return to


def build(folder, name):
    env = dict(os.environ, CARGO_TARGET_DIR=str(WORK / "cargo"))
    if sys.platform == "linux":
        env["OPENH264_HEADERS"] = str(headers())
        if platform.machine() == "x86_64":  # Judging the looks takes three times as long without it.
            env.setdefault("RUSTFLAGS", "-C target-cpu=x86-64-v3")
    locked = ["--locked"] if folder == ROOT else []
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "laminar-perf", *locked], cwd=folder, env=env, check=True, stdout=sys.stderr)
    made = WORK / f"laminar-perf-{name}"
    # In this order, or a program that still runs would be written to.
    shutil.copy2(WORK / "cargo/release/laminar-perf", f"{made}.part")
    os.replace(f"{made}.part", made)
    return made


def measure(program, scene, link, draw, *more):
    p = subprocess.run([program, scene, ROOT / f"tests/perf/links/{link}.toml", str(draw), *more], capture_output=True, text=True, timeout=300)
    if p.returncode:
        return {"scene": scene, "link": link, "seed": draw, "failed": p.stderr.strip()[-400:] or f"exit {p.returncode}"}
    return json.loads(p.stdout)


def places():
    """The encoder takes one core less than there are, for part of the time."""
    cores = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count()
    return max(1, cores // 2)


def run(programs, more=((),), links=LINKS):
    """Every scene on every link, the builds side by side."""
    draws = lambda s, l: range(1, 1 + (LETTERS if (s, l) == ("typing", "wifi") else DRAWS[l]))
    jobs = [(p, s, l, d, m) for l in links for s in SCENES for d in draws(s, l) for p in programs for m in more]
    # The long ones first, so that none runs alone at the end.
    jobs.sort(key=lambda j: -list(SCENES).index(j[1]))
    with ThreadPoolExecutor(places()) as pool:
        rows = list(pool.map(lambda j: measure(j[0], *j[1:4], *j[4]), jobs))
    out = {}
    for (p, *_, m), row in zip(jobs, rows):
        out.setdefault((p, m), []).append(row)
    return out


def work(programs, turns=3):
    """What the engine itself costs the two computers, in ms of a processor for each picture. That is
    real time, so nothing runs beside it, the builds take turns, and the quickest turn counts."""
    out = {p: {} for p in programs}
    for scene in ("scroll", "film"):
        rows = {p: [] for p in programs}
        for turn in range(turns):
            for p in programs[:: 1 if turn % 2 else -1]:
                rows[p].append(measure(p, scene, "lan", 1))
        for p in programs:
            good = [r for r in rows[p] if "failed" not in r]
            for key in ("send_ms", "receive_ms"):
                if good:
                    out[p].setdefault(key, []).append(min(r[key] for r in good))
    return {p: {k: statistics.mean(v) for k, v in o.items()} for p, o in out.items()}


def value(rows, scenes, key, link):
    """The mean over the scenes, each the mean of its draws."""
    each = []
    for s in scenes:
        got = [r[key] for r in rows if r["scene"] == s and r["link"] == link and r.get(key) is not None]
        if got:
            each.append(statistics.mean(got))
    return statistics.mean(each) if each else None


def broken(rows):
    """What no gain makes up for."""
    out = []
    for r in rows:
        where = f"{SCENES[r['scene']]}, {LINKS[r['link']]}, draw {int(r['seed'])}"
        if "failed" in r:
            out.append(f"{where}: it ended early, the log says why")
            continue
        if r["keys_missing"]:
            out.append(f"{where}: {int(r['keys_missing'])} typed letters never came")
        if r["rest_current"] is not None and r["rest_current"] < 1:
            out.append(f"{where}: an old picture stayed on the screen")
        if (r["stand_ms"] or 0) > 1000:
            out.append(f"{where}: the picture froze for {r['stand_ms'] / 1000:.1f} s")
    return out


def judge(old, new):
    """Each number of each scene on each link: old value, new value and what that means."""
    out = []
    for name, scenes, key, unit, more, share, least in READINGS:
        for scene in scenes:
            cells = {}
            for link in LINKS:
                a, b = value(old, [scene], key, link), value(new, [scene], key, link)
                if a is None or b is None:
                    cells[link] = None
                    continue
                if unit == "%":
                    a, b = 100 * a, 100 * b
                step = (b - a) * (1 if more else -1)
                limit = max(least, share * abs(a))
                cells[link] = [a, b, BETTER if step > limit else WORSE if step < -limit else SAME]
            out.append({"name": name, "scene": scene, "key": key, "unit": unit, "cells": cells})
    # The looks come first. Less data doesn't make up for a worse picture, and more data is no fault
    # when it buys a better one, at five points or more for twice the data.
    by = {(r["scene"], r["key"]): r["cells"] for r in out}
    for scene in MOVING:
        for link in LINKS:
            looks, worst, *data = (by[scene, key][link] for key in ("looks", "looks_worst", "mbps", "peak_mbps"))
            if not looks or not worst:
                continue
            # The one that moved, and the worse one if both did.
            looks = min(looks, worst, key=lambda c: (WORSE, BETTER, SAME).index(c[2]))
            if looks[2] == SAME:
                continue
            for d in data:
                if d[2] != SAME and d[2] != looks[2] and (looks[2] == WORSE or looks[1] - looks[0] >= 5 * math.log2(d[1] / d[0])):
                    d[2] = PRICE
    return out


def strained(old, new):
    """The engine's own work for each picture. It is real time on a computer that others use too, so
    only a large step counts."""
    out = {}
    for who, key in (("host", "send_ms"), ("viewer", "receive_ms")):
        a, b = old[key], new[key]
        out[who] = [a, b, SAME if abs(b - a) < max(.2, .2 * a) else WORSE if b > a else BETTER]
    return out


def conclude(result):
    """What the numbers say. Everything in the report comes from here, so that a result from somebody
    else's computer can put nothing but numbers into it."""
    old, now = result["rows"]
    if not old:  # Nothing to compare with, but it must work.
        return {"identical": False, "readings": [], "broken": broken(now), "work": {}}
    kind = lambda b: re.sub(r"[\d.]+", "", b.split(": ")[1])
    before = {(b.split(":")[0], kind(b)) for b in broken(old)}
    return {
        "identical": [r.get("digest") for r in old] == [r.get("digest") for r in now] and not any("failed" in r for r in now),
        "readings": judge(old, now),
        "broken": [b for b in broken(now) if (b.split(":")[0], kind(b)) not in before],
        "work": strained(*result["work"]) if result.get("work") else {},
    }


def join(files):
    """The parts that several computers measured, each on its own links, as one result."""
    parts = [json.loads(f.read_text()) for f in files]
    if all(p.get("same") for p in parts):
        return parts[0]
    parts = [p for p in parts if "rows" in p]
    if len({(p["base"], p["new"]) for p in parts}) != 1:
        sys.exit("these parts are of different builds")
    return parts[0] | {
        "rows": [[r for p in parts for r in p["rows"][i]] for i in (0, 1)],
        "work": next((p["work"] for p in parts if p.get("work")), None),
        "seconds": max(p["seconds"] for p in parts),
    }


def verdict(result):
    if result.get("same"):
        return 0
    found = conclude(result)
    return 2 if found["broken"] else int(WORSE in marks(found))


def marks(found):
    """What each number came out as."""
    return [c[2] for r in (*found["readings"], {"cells": found["work"]}) for c in r["cells"].values() if c]


def shown(v, unit):
    return f"{v:.0f}" if unit == "kB" or abs(v) >= 100 else f"{v:.1f}"


def table(rows):
    """Name, unit and cells of each line."""
    out = [f"| | {' | '.join(LINKS.values())} |", "|---|" + "---|" * len(LINKS)]
    for name, unit, cells in rows:
        line = []
        for c in cells.values():
            if not c:
                line.append("")
            elif shown(c[0], unit) == shown(c[1], unit):
                line.append(shown(c[1], unit))
            else:
                line.append(f"{SIGN.get(c[2], '')} {shown(c[0], unit)} → {shown(c[1], unit)}".strip())
        out.append(f"| {name}, {unit} | {' | '.join(line)} |")
    return out


def report(result):
    """For the run's summary page, and the comment on a pull request."""
    out = ["### What this change does to the stream", ""]
    if result.get("same"):
        return "\n".join([*out, "**Nothing.** It changes no file that the stream is made of, so nothing was measured.", ""])
    found = conclude(result)
    if found["broken"]:
        out += ["**⛔ Something broke:**", "", *[f"- {b}" for b in found["broken"][:8]], ""]
    cells = marks(found)
    if not result["rows"][0]:
        out += ["**Nothing to compare with.** The build before this one doesn't exist or doesn't compile, so these are the numbers of the new one alone.", ""]
    elif found["identical"] and not {WORSE, BETTER} & set(cells):
        out += ["**Nothing.** Every packet has the size it had and comes when it came, and the pictures that were looked at are exactly the same as before.", ""]
    else:
        words = [f"{SIGN[w]} {cells.count(w)} {t}" for w, t in ((WORSE, "worse"), (BETTER, "better"), (PRICE, "data that goes with it")) if w in cells]
        out += [f"**{', '.join(words) or 'No difference that counts'}**, of {len(cells)} readings.", ""]
        moved = [r for r in found["readings"] if any(c and c[2] != SAME for c in r["cells"].values())]
        # What got worse stands first.
        moved.sort(key=lambda r: min((WORSE, PRICE, BETTER, SAME).index(c[2]) for c in r["cells"].values() if c))
        lines = [(f"{r['name']}: {SCENES[r['scene']]}", r["unit"], r["cells"]) for r in moved]
        if lines:
            out += [*table(lines[:14]), ""]
        if lines[14:]:
            out += [f"<details><summary>{len(lines) - 14} more</summary>", "", *table(lines[14:]), "", "</details>", ""]
    if not found["identical"]:
        means = []
        for name, scenes, key, unit, *_ in READINGS:
            cells = {}
            for link in LINKS:
                a, b = (value(rows, scenes, key, link) for rows in result["rows"])
                k = 100 if unit == "%" else 1
                a = a if result["rows"][0] else b
                cells[link] = None if a is None or b is None else [k * a, k * b, SAME]
            means.append((name, unit, cells))
        out += ["<details><summary>All readings, each the mean of its scenes</summary>", "", *table(means), "", "</details>", ""]
    if found["work"]:
        line = ", ".join(f"{who} {SIGN.get(m, '')} {a:.2f} → {b:.2f} ms".replace("  ", " ") for who, (a, b, m) in found["work"].items())
        out += [f"The engine's own work for each picture: {line}. That is real time, so only a fifth more or less counts.", ""]
    missing = [n for l, n in LINKS.items() if not any(r["link"] == l for r in result["rows"][1])]
    if missing:
        out += [f"⚪ Not measured: {', '.join(missing)}.", ""]
    plain = lambda c: re.sub(r"[^0-9a-z ]", "", str(c))[:10]
    which = f"{plain(result['base'])} against {plain(result['new'])}" if result["rows"][0] else plain(result["new"])
    out += [f"<sub>{which}, measured here in {result['seconds']:.0f} s. Real coding and decoding on the processor, simulated network and clock. "
            "Delay is without the capture, a graphics card's encoder and the screen. Looks are SSIMULACRA2 points: 100 is the same picture.</sub>", ""]
    return "\n".join(out)


def spread():
    """The same build, with each picture taken up to 0.2 ms later. It says what chance does."""
    program = build(ROOT, "new")
    nudges = [(), *(("--nudge", str(n)) for n in (13, 37, 61, 89, 113, 151, 197))]
    got = run([program], more=nudges)
    sets = [got[program, n] for n in nudges]
    worst = {}
    for rows in sets[1:]:
        for r in judge(sets[0], rows):
            share, least = next(x[5:] for x in READINGS if x[0] == r["name"])
            for link, c in r["cells"].items():
                if c:
                    at = f"{r['name']}: {SCENES[r['scene']]}, {LINKS[link]}"
                    worst[at] = max(worst.get(at, 0), abs(c[1] - c[0]) / max(least, share * abs(c[0])))
    print(f"How much of the smallest difference that counts chance makes, the largest 20 of {len(worst)}:")
    for at, part in sorted(worst.items(), key=lambda x: -x[1])[:20]:
        print(f"{part:6.0%}  {at}")


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("base", nargs="?")
    a.add_argument("new", nargs="?")
    a.add_argument("--out", type=Path)
    a.add_argument("--all", action="store_true", help="measure even if no file of the stream changed")
    a.add_argument("--links", type=lambda v: v.split(","), default=list(LINKS), help="only these, such as lan,slow")
    a.add_argument("--read", type=Path, nargs="+", help="show a result again, or the parts of one")
    a.add_argument("--spread", action="store_true")
    a = a.parse_args()
    if a.spread:
        return spread()
    if a.read:
        result = join(a.read)
        print(report(result))
        return verdict(result)
    begin = time.monotonic()
    new = commit(a.new) if a.new else None
    if a.new and not new:
        sys.exit(f"no commit {a.new}")
    if a.base and not commit(a.base):
        sys.exit(f"no commit {a.base}")
    base = commit(a.base) if a.base else git("merge-base", new or "HEAD", "main")
    result = {"base": base, "new": new or "these files"}
    if base and not a.all and same(base, new):
        result["same"] = True
    else:
        WORK.mkdir(parents=True, exist_ok=True)
        alone = open(WORK / "lock", "w")
        fcntl.flock(alone, fcntl.LOCK_EX)
        old = old_build(base)
        now = build(tree(new, "new"), "new")
        programs = [p for p in (old, now) if p]
        built = time.monotonic()
        got = run(programs, links=a.links)
        result["rows"] = [got[old, ()] if old else [], got[now, ()]]
        for r in result["rows"][1]:
            if "failed" in r:
                print(f"{r['scene']}, {r['link']}, {r['seed']}: {r['failed']}", file=sys.stderr)
        if old and "lan" in a.links:
            result["work"] = list(work(programs).values())
        result["build_s"] = built - begin
    result["seconds"] = time.monotonic() - begin
    text = report(result)
    if a.out:
        a.out.mkdir(parents=True, exist_ok=True)
        (a.out / "report.md").write_text(text)
        (a.out / "result.json").write_text(json.dumps(result))
    print(text)
    return verdict(result)


if __name__ == "__main__":
    try:
        code = main()
    except Exception:
        traceback.print_exc()
        code = 2
    except SystemExit as e:  # 1 would say that a number got worse.
        if isinstance(e.code, str):
            print(e.code, file=sys.stderr)
        code = 2 if isinstance(e.code, str) else e.code
    sys.exit(code)
