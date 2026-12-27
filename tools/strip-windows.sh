#!/bin/bash
# strip-windows.sh FILE...: take the names of functions out of Windows programs. If the
# repository has a folder var, a copy with them stays in var/symbols, to read a crash
# report with; otherwise in out/symbols. The number
# in a copy's name is the start of the shipped program's SHA-256, so an installed
# laminar-host.exe finds its own. A signature changes that number: go by the commit then, which
# tools/source.py reads from the program. OFFSET is where Windows says that it crashed:
#   llvm-symbolizer --relative-address -e var/symbols/COMMIT-NAME-NUMBER OFFSET
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here" && cd "$(git rev-parse --git-common-dir)/.." && pwd)
commit=$(git -C "$here" rev-parse --short=8 HEAD)
if [[ -d $root/var ]]; then to=$root/var/symbols; else to=$here/out/symbols; fi
mkdir -p "$to"
for file; do
  x86_64-w64-mingw32-strip -o "$file.small" "$file"
  # A multiple of 8 bytes, as signing needs it, so that nothing is added after the number is taken.
  while (($(wc -c <"$file.small") % 8)); do printf '\0' >>"$file.small"; done
  number=$( (sha256sum "$file.small" 2>/dev/null || shasum -a 256 "$file.small") | cut -c1-8)
  mv "$file" "$to/$commit-$(basename "$file" | tr ' ' _)-$number"
  mv "$file.small" "$file"
done
find "$to" -type f -mtime +60 -delete
