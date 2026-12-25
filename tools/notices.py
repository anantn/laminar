#!/usr/bin/env python3
"""The licence texts that a built program has to bring along, in one file.

    tools/notices.py OUT TARGET      such as x86_64-pc-windows-gnu

First NOTICE and THIRD-PARTY.md, then FFmpeg's and the font's licence, then each text that comes with a crate,
once, with the names of all crates that have it. Crates only for tests are in it too.
"""
import json, os, re, subprocess, sys

TOP = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
IS_LICENCE = re.compile(r"(licen[sc]e|copying|notice|copyright)", re.I)


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read().replace("\r\n", "\n").strip()


def crates(target):
    """(name and version, its licence as declared, its licence files' texts) of everything that isn't ours."""
    out = subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
                         cwd=TOP, check=True, stdout=subprocess.PIPE).stdout
    data = json.loads(out)
    used = {node["id"] for node in data["resolve"]["nodes"]}
    for p in sorted(data["packages"], key=lambda p: (p["name"], p["version"])):
        folder = os.path.dirname(p["manifest_path"])
        ours = p["source"] is None and not os.path.relpath(folder, TOP).startswith("vendor" + os.sep)
        if p["id"] not in used or ours:
            continue
        files = sorted(f for f in os.listdir(folder)
                       if IS_LICENCE.search(f) and os.path.isfile(os.path.join(folder, f)) and not f.endswith((".rs", ".toml")))
        yield f"{p['name']} {p['version']}", p["license"] or p["license_file"], p["authors"], [read(os.path.join(folder, f)) for f in files]


def notices(target):
    parts = [read(os.path.join(TOP, f)) for f in ("NOTICE", "THIRD-PARTY.md", "licenses/LGPL-2.1.txt", "clients/windows/ui/fonts/OFL.txt")]
    texts, without = {}, []
    for name, licence, authors, found in crates(target):
        for text in found:
            texts.setdefault(" ".join(text.split()), (text, []))[1].append(name) # Only wrapped otherwise: the same.
        if not found:
            without.append(f"{name}: {licence}" + (f", by {', '.join(authors)}" if authors else ""))
    if not texts:
        raise SystemExit("no licence text found for any crate")
    parts += [f"Rust crates: {', '.join(names)}\n\n{text}" for text, names in texts.values()]
    if without:
        parts.append("Rust crates that come without a text of their licence:\n\n" + "\n".join(without))
    return f"\n\n{'=' * 78}\n\n".join(parts) + "\n"


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    text = notices(sys.argv[2])
    with open(sys.argv[1], "w", encoding="utf-8") as f:
        f.write(text)
