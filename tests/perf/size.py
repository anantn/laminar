#!/usr/bin/env python3
"""How big each program gets by a change: BASE and NEW built the same way, one after the other.

    tests/perf/size.py WHAT[,WHAT...] BASE [NEW] [--out FOLDER]
    tests/perf/size.py --touched BASE [NEW] [--out FOLDER]   which Apple apps need measuring
    tests/perf/size.py --join FOLDER...        one table out of the results of several computers
    tests/perf/size.py --list                  what there is, and where it can be built

Both are built in one folder of their own (target/perf/size), so the second build compiles only
what the change touched. "Installed" is the sum of the files, "compressed" each file packed by itself. The real downloads differ a little.
"""
import argparse
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import traceback
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / "target/perf/size"
# Who can build it, what builds it, and what a person gets. Tools and signatures as in README.md.
PROGRAMS = {
    "mac": ("Mac app, viewer and host", "Darwin", "IDENTITY=- bash clients/apple/apple.sh macos", ["target/live/macosx/Laminar.app"]),
    "iphone": ("iPhone and iPad app", "Darwin", "bash clients/apple/apple.sh ios", ["target/live/iphoneos/Laminar.app"]),
    "tv": ("Apple TV app", "Darwin", "bash clients/apple/apple.sh tvos", ["target/live/appletvsimulator/Laminar.app"]),
    "windows-host": ("Windows host", "Darwin Linux", "bash hosts/windows/build.sh", ["out/win/*.exe"]),
    "windows-viewer": ("Windows viewer", "Darwin Linux", "OUT=out/size bash clients/windows/windows.sh", ["out/size/laminar-viewer.exe"]),
    "windows-app": ("Windows app around both", "Windows", "cd clients/windows/app && dotnet build -c Release", ["clients/windows/app/bin/Release/net*/win-x64"]),
    "linux-host": ("Linux host", "Linux", "bash hosts/linux/build.sh", ["target/linux/laminar"]),
    "linux-viewer": ("Linux viewer", "Linux", "cargo build --locked --release -p laminar-desktop", ["target/release/laminar-desktop"]),
    "deck": ("Steam Deck viewer", "Linux", "bash clients/deck/build.sh", ["out/deck/laminar"]),
    "web": ("Web viewer", "Darwin Linux", "bash clients/web/build.sh", ["clients/web/web"]),
    "web-server": ("Page server for browsers", "Darwin Linux", "bash clients/web/build.sh && cargo build --locked --release -p laminar-web", ["target/release/laminar-web"]),
    "android": ("Android app", "Darwin Linux", "bash clients/android/android.sh", ["target/android/gradle/outputs/apk/release/laminar-release.apk"]),
}
# A difference that counts: this share of the program, and at least so many bytes.
SHARE, LEAST = .005, 20_000
# What goes into the Apple apps besides their Swift files, and what measures them. The core counts without its guides.
CORE = ("core", "vendor")
SHARED = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "clients/icons/icons.json", "clients/web/Cargo.toml",
          "clients/web/build.rs", "clients/web/src", "clients/web/web", "tests/harness/trace", "clients/apple/apple.sh",
          "clients/apple/Info.plist", "tools/strip.sh", "tools/version.sh", "tests/perf/size.py", "tests/perf/tools.sh",
          ".github/workflows/performance.yml")
APPLE = {
    "mac": ("macos", "the Mac app", ("hosts/mac/bundle.sh", "hosts/mac/host.sh", "hosts/mac/host.h",
                                     "hosts/mac/Virtual.m", "hosts/mac/mono-glyph.png", "tools/speech.sh")),
    "iphone": ("ios", "the iPhone and iPad app", ("clients/apple/Assets.xcassets",)),
    "tv": ("tvos", "the Apple TV app", ("clients/apple/TVAssets.xcassets",)),
}


def git(*args, cwd=ROOT):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def swift(*command):
    """Ask the build which files it would give to swiftc, also on Linux."""
    with tempfile.TemporaryDirectory() as folder:
        xcrun, args = Path(folder, "xcrun"), Path(folder, "args")
        xcrun.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >> "$ARGS"\n')
        xcrun.chmod(0o755)
        env = dict(os.environ, CHECK="1", PATH=folder + os.pathsep + os.environ["PATH"], ARGS=str(args))
        for key in ("FIXTURE", "EMULATE", "UPDATES", "IOS_OUT", "DEVICE_ONLY"):
            env.pop(key, None)
        subprocess.run(["bash", *command], cwd=ROOT, env=env, check=True, stdout=sys.stderr)
        files = {p for p in args.read_text().splitlines() if p.endswith(".swift")}
        if not files:
            raise RuntimeError(f"No Swift files from {' '.join(command)}")
        return files


def apple_files():
    files = {name: swift("clients/apple/apple.sh", target) for name, (target, *_) in APPLE.items()}
    files["mac"].update(swift("hosts/mac/host.sh"))
    return files


def touched(files):
    files = [f for f in files if not (f.endswith(".md") and f.partition("/")[0] in CORE)]

    def changed(paths):
        return any(f == p or f.startswith(p + "/") for f in files for p in paths)

    shared = changed((*CORE, *SHARED))
    sources = apple_files()
    return {n: shared or changed((*paths, *sources[n])) for n, (_, _, paths) in APPLE.items()}


def commits(before, after):
    new = git("rev-parse", "--verify", "--end-of-options", f"{after}^{{commit}}")
    try:
        base = git("rev-parse", "--verify", "--quiet", "--end-of-options", f"{before}^{{commit}}")
    except subprocess.CalledProcessError as e:
        if e.returncode != 1:
            raise
        base = None  # The first commit of all has none before it.
    return base, new


def changes(before, after="HEAD"):
    base, new = commits(before, after)
    if not base:
        return dict.fromkeys(APPLE, True)
    paths = subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", base, new], cwd=ROOT)
    return touched(os.fsdecode(paths).split("\0")[:-1])


def weigh(folder, patterns):
    """Every file with its size, as it is and compressed."""
    out = {}
    for pattern in patterns:
        found = sorted(folder.glob(pattern))
        if not found:
            raise RuntimeError(f"nothing at {pattern}")
        for top in found:
            for f in sorted(top.rglob("*")) if top.is_dir() else [top]:
                # Signatures and links aren't ours to count.
                if f.is_file() and not f.is_symlink() and "_CodeSignature" not in f.parts:
                    data = f.read_bytes()
                    out[str(f.relative_to(top.parent if top.is_file() else top))] = [len(data), len(zlib.compress(data, 6))]
    return out


def build(what, commit):
    """The programs of a commit that can be built here. One that fails says so and stops no other."""
    if not (WORK / ".git").exists():
        shutil.rmtree(WORK, ignore_errors=True)
        git("worktree", "prune")
        git("worktree", "add", "--detach", "--force", str(WORK), commit)
    git("checkout", "--force", "--detach", commit, cwd=WORK)
    # What another commit's build left among the sources could end up in this one's programs.
    git("clean", "-fdxq", "-e", "target", "-e", "out", cwd=WORK)
    env = {k: v for k, v in os.environ.items() if k not in ("CARGO_TARGET_DIR", "LAMINAR_SPEECH")}
    out = {}
    for name in what:
        _, where, command, patterns = PROGRAMS[name]
        if platform.system() not in where:
            sys.exit(f"{name} is built on {where.replace(' ', ' or ')}")
        for old in (f for p in patterns if p.startswith(("target/", "out/")) for f in WORK.glob(p)):
            shutil.rmtree(old) if old.is_dir() else old.unlink()
        # By the PATH. Windows itself would look in System32 first, where another bash is.
        done = subprocess.run([shutil.which("bash"), "-c", command], cwd=WORK, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
        if done.returncode:
            print(f"{name} of {commit[:10]} didn't build:\n{done.stdout[-3000:]}", file=sys.stderr)
            out[name] = None
        else:
            try:
                out[name] = weigh(WORK, patterns)
            except RuntimeError as e:
                print(f"{name} of {commit[:10]}: {e}", file=sys.stderr)
                out[name] = None
    return out


def total(files, k):
    return sum(f[k] for f in files.values())


def judge(a, b):
    if b is None:
        return "🔴" if a else "⚪"
    if a is None:
        return ""
    step = max((total(b, k) - total(a, k) for k in (0, 1)), key=abs)
    return "" if abs(step) < max(LEAST, SHARE * total(a, 0)) else "🔴" if step > 0 else "🟢"


def size(n):
    return f"{n / 1e6:.2f} MB" if abs(n) >= 1e6 else f"{n / 1e3:.0f} kB"


def table(result, unchanged=()):
    """Programs whose size moved stand above, the others are folded."""
    lines, quiet, alone = [], [], []
    for name, (title, *_) in PROGRAMS.items():
        if name not in result:
            continue
        a, b = result[name]
        sign = judge(a, b)
        if b is None:
            lines.append(f"| {sign} {title} | {'doesn’t build any more' if a else 'didn’t build'} | |")
            continue
        if a is None:
            alone.append(title)
            quiet.append(f"| {title} | {size(total(b, 0))} | {size(total(b, 1))} |")
            continue
        cells = []
        for k in (0, 1):
            x, y = total(a, k), total(b, k)
            step = f" ({'+' if y > x else '−'}{size(abs(y - x))}, {100 * (y - x) / x:+.1f}%)" if abs(y - x) >= 1000 else ""
            cells.append(size(y) + step)
        (lines if sign else quiet).append(f"| {sign} {title} | {' | '.join(cells)} |".replace("|  ", "| "))
        if sign:
            moved = sorted(((b.get(f, [0])[0] - a.get(f, [0])[0], f) for f in {*a, *b}), key=lambda m: -abs(m[0]))
            if len(moved) > 1:
                lines.append(f"| ↳ most of it in `{re.sub(r"[^\w ./+-]", "?", moved[0][1])[:80]}` | {'+' if moved[0][0] > 0 else '−'}{size(abs(moved[0][0]))} | |")
    head = ["| | Installed | Compressed |", "|---|---|---|"]
    out = ["### What it does to the size of the programs", ""]
    skipped = [title for n, (_, title, _) in APPLE.items() if n in unchanged]
    if skipped:
        names = ", ".join(skipped[:-1]) + " and " + skipped[-1] if len(skipped) > 1 else skipped[0]
        out += [f"We skipped {names} because nothing used to build or measure {'it' if len(skipped) == 1 else 'them'} changed.", ""]
        if not result:
            return "\n".join(out)
    if alone:
        out += [f"**Nothing to compare with** for {', '.join(alone)}: the build before this one doesn't exist or doesn't compile.", ""]
    out += [*head, *lines, ""] if lines else [] if alone else [f"**No program changed by a size that counts**, of {len(quiet)}.", ""]
    if quiet:
        out += ["<details><summary>" + ("The others" if lines else "All sizes") + "</summary>", "", *head, *quiet, "", "</details>", ""]
    return "\n".join(out)


def join(folders):
    """The results of several computers. One from a pull request brings numbers, and no words of its own."""
    out, unchanged = {}, set()
    for folder in folders:
        for f in sorted(Path(folder).rglob("size.json")):
            out.update({n: r for n, r in json.loads(f.read_text()).items() if n in PROGRAMS})
        for f in Path(folder).rglob("unchanged.json"):
            try:
                names = json.loads(f.read_text())
            except ValueError:
                continue
            if isinstance(names, list):
                unchanged.update(n for n in APPLE if n in names)
    return out, unchanged - out.keys()


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("what", nargs="?")
    a.add_argument("commits", nargs="*")
    a.add_argument("--out", type=Path)
    a.add_argument("--touched", nargs="+", metavar="COMMIT")
    a.add_argument("--join", action="store_true")
    a.add_argument("--list", action="store_true")
    a = a.parse_args()
    if a.list:
        for name, (title, where, command, _) in PROGRAMS.items():
            print(f"{name:15} {title:27} {where.replace(' ', ', '):14} {command}")
        return 0
    if a.touched:
        if len(a.touched) > 2 or a.what is not None:
            sys.exit("--touched takes BASE and optionally NEW")
        needed = changes(*a.touched)
        if a.out:
            a.out.mkdir(parents=True, exist_ok=True)
            (a.out / "unchanged.json").write_text(json.dumps([n for n in needed if not needed[n]]))
        for name, yes in needed.items():
            print(f"{name}={str(yes).lower()}")
        return 0
    unchanged = ()
    if a.join:
        result, unchanged = join([a.what, *a.commits])
    else:
        before, after = (*a.commits, "HEAD")[:2]
        base, new = commits(before, after)
        what = a.what.split(",")
        # Another one beside it would build the other's files.
        WORK.parent.mkdir(parents=True, exist_ok=True)
        alone = open(f"{WORK}.lock", "w")
        if platform.system() != "Windows":
            import fcntl
            fcntl.flock(alone, fcntl.LOCK_EX)
        old, now = build(what, base) if base else dict.fromkeys(what), build(what, new)
        result = {n: [old[n], now[n]] for n in what}
    report = table(result, unchanged)
    if a.out:
        a.out.mkdir(parents=True, exist_ok=True)
        (a.out / "size.json").write_text(json.dumps(result))
        (a.out / "size.md").write_text(report)
    print(report)
    if any(b is None for _, b in result.values()):
        return 2
    return int(any(judge(*r) == "🔴" for r in result.values()))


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
