#!/bin/bash
# Writes core/live/include/Live.h from the live crate. With --check, only
# says whether the checked-in header is current (exit 1 if not).
set -eu
cd "$(dirname "$0")/.."
out=core/live/include/Live.h
if [[ ${1:-} == --check ]]; then
  shift
  out=$(mktemp)
  trap 'rm -f "$out"' EXIT
  check=1
fi
cbindgen --quiet --config core/live/cbindgen.toml --crate laminar-live --output "$out" "$@"
# The share link's calls exist on every OS, but cbindgen sees the Windows
# `Server` first and fences them in _WIN32. Unfence them.
python3 - "$out" <<'PY'
import re
import sys

path = sys.argv[1]
text = open(path).read()
fence = re.compile(r"#if defined\(_WIN32\)\n((?:(?!#endif).*\n)*?)#endif\n")
text = fence.sub(lambda m: m[1] if "live_share_" in m[1] else m[0], text)
open(path, "w").write(text)
PY
if [[ -n ${check:-} ]] && ! cmp -s "$out" core/live/include/Live.h; then
  diff -u core/live/include/Live.h "$out" | head -20 >&2
  echo "Live.h is out of date: run tools/header.sh" >&2
  exit 1
fi
