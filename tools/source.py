#!/usr/bin/env python3
"""Say which commit a Laminar host, viewer or test program was built from.

    tools/source.py FILE...                  print it
    tools/source.py --expect COMMIT FILE...  fail unless every file is that commit

Check the installed file itself, on the machine that runs it or copied back.
"""

import argparse
import re
import subprocess
import sys
from pathlib import Path


def sources(binary):
    marks = re.findall(rb"laminar-source ([^;\0]{1,64});", binary)
    # An installer has it only in its version details, which are UTF-16.
    marks += [m.replace(b"\0", b"") for m in re.findall("laminar-source ".encode("utf-16-le") + rb"((?:[^;\0]\0){1,64});\0", binary)]
    return sorted({m.decode(errors="replace") for m in marks})


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--expect")
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args(argv)
    want = args.expect and subprocess.check_output(
        ["git", "rev-parse", "--verify", args.expect + "^{commit}"], text=True
    ).strip()
    bad = False
    for path in args.files:
        found = sources(path.read_bytes())
        # A "+" means that the sources had changes that were never committed.
        bad |= len(found) != 1 or bool(want and found != [want])
        print(path, " and ".join(found) or "has no mark, so its commit can't be proven")
    return int(bad)


if __name__ == "__main__":
    sys.exit(main())
