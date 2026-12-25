#!/bin/bash
# strip.sh FILE: take the names of functions out of a Mac or iPhone program before it
# is signed. If the repository has a folder var, a copy with them stays in var/symbols,
# to read a crash report with. OFFSET is
# the number after the load address in a line of the report (atos finds no names here):
#   lldb -b -o "image lookup -a 0x100000000+OFFSET" var/symbols/COMMIT-NAME-UUID
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && cd "$(git rev-parse --git-common-dir)/.." && pwd)
commit=$(git -C "$(dirname "$0")" rev-parse --short=8 HEAD)
uuid=$(dwarfdump --uuid "$1" | awk '{print substr($2, 1, 8); exit}')
if [[ -d $root/var ]]; then
  mkdir -p "$root/var/symbols"
  cp -c "$1" "$root/var/symbols/$commit-$(basename "$1" | tr ' ' _)-$uuid" 2>/dev/null || cp "$1" "$root/var/symbols/$commit-$(basename "$1" | tr ' ' _)-$uuid"
  find "$root/var/symbols" -type f -mtime +60 -delete
fi
xcrun strip "$1" 2> >(grep -v "will invalidate the code signature" >&2)
