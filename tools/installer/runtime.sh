#!/bin/bash
# runtime.sh DEST: Microsoft's Visual C++ runtime, which transcribe.dll needs and an empty Windows lacks. Three files, unmodified, of
# the installer that https://aka.ms/vs/17/release/vc_redist.x64.exe led to on 25 December 2026. Needs nothing but curl and Python.
set -euo pipefail
sum=cc0ff0eb1dc3f5188ae6300faef32bf5beeba4bdd6e8e445a9184072096b713b
from=https://download.visualstudio.microsoft.com/download/pr/ced55bd0-7b56-4221-832d-ba87f2f40e8c/CC0FF0EB1DC3F5188AE6300FAEF32BF5BEEBA4BDD6E8E445A9184072096B713B/VC_redist.x64.exe
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fLsS --retry 5 --retry-all-errors --max-time 300 "$from" -o "$work/redist.exe"
echo "$sum  $work/redist.exe" | { sha256sum -c - 2>/dev/null || shasum -a 256 -c -; } >/dev/null
mkdir -p "$1"
python3 -I - "$work/redist.exe" "$1" <<'E'
import pathlib, struct, sys, zlib


def cabinet(data):
    """{name: content} of a cabinet with one folder in MSZIP: blocks of deflate that refer to the 32 KB before them."""
    entry, folders, files, flags = *struct.unpack_from("<I", data, 16), *struct.unpack_from("<HHH", data, 26)
    head, room = 36, 0
    if flags & 4:  # room left for others, in the header and before each block
        more, _, room = struct.unpack_from("<HBB", data, 36)
        head = 40 + more
    at, blocks, kind = struct.unpack_from("<IHH", data, head)
    assert (folders, kind & 15) == (1, 1), "another kind of cabinet"
    whole = bytearray()
    for _ in range(blocks):
        packed, plain = struct.unpack_from("<HH", data, at + 4)
        block = data[at + 8 + room : at + 8 + room + packed]
        out = zlib.decompressobj(-15, zdict=bytes(whole[-32768:])).decompress(block[2:])
        assert block[:2] == b"CK" and len(out) == plain, "a broken cabinet"
        whole += out
        at += 8 + room + packed
    found = {}
    for _ in range(files):
        size, start = struct.unpack_from("<II", data, entry)
        end = data.index(b"\0", entry + 16)
        found[data[entry + 16 : end].decode()] = whole[start : start + size]
        entry = end + 1
    return found


# Two cabinets lie one after the other in the program. The second has one with the 64-bit libraries, called a12.
data, at, cabinets = pathlib.Path(sys.argv[1]).read_bytes(), 0, []
while (at := data.find(b"MSCF\0\0\0\0", at)) >= 0:
    size = struct.unpack_from("<I", data, at + 8)[0]
    if 1000 < size <= len(data) - at:
        cabinets.append(data[at : at + size])
        at += size
    else:
        at += 4
libraries = cabinet(cabinet(cabinets[1])["a12"])
for name in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
    (pathlib.Path(sys.argv[2]) / name).write_bytes(libraries[name + "_amd64"])
E
