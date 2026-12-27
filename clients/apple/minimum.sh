#!/bin/bash
# Does every program in an app start on the oldest system that the app promises?
#   clients/apple/minimum.sh Laminar.app
# 0.13's sharing part asked for macOS 27.3 while the app promised 27.0: its build
# named no version, so the compiler took the one of the Mac that built it.
set -euo pipefail
app=${1%/}
info=$app/Contents/Info.plist key=LSMinimumSystemVersion
if [[ ! -f $info ]]; then info=$app/Info.plist key=MinimumOSVersion; fi
promised=$(plutil -extract "$key" raw "$info")
newer() { [[ $1 != "$2" && $(printf '%s\n%s\n' "$1" "$2" | sort -V | tail -1) == "$1" ]]; }
seen=0 bad=0
while IFS= read -r -d '' file; do
  # One line for each architecture. Old programs say "version" under LC_VERSION_MIN.
  for asks in $(vtool -show-build "$file" 2>/dev/null | awk '/LC_VERSION_MIN/ { old = 1 } $1 == "minos" || (old && $1 == "version") { print $2; old = 0 }'); do
    seen=$((seen + 1))
    if newer "$asks" "$promised"; then
      echo "${file#"$app"/} asks for $asks, but the app promises $promised" >&2
      bad=1
    fi
  done
done < <(find "$app" -type f \( -perm +111 -o -name '*.dylib' \) -print0)
# An app inside may promise more than the one around it.
while IFS= read -r -d '' inner; do
  asks=$(plutil -extract LSMinimumSystemVersion raw "$inner" 2>/dev/null) || continue
  if newer "$asks" "$promised"; then
    echo "${inner#"$app"/} asks for $asks, but the app promises $promised" >&2
    bad=1
  fi
done < <(find "$app" -mindepth 3 -name Info.plist -print0)
if [[ $seen == 0 ]]; then echo "No program found in $app" >&2; exit 1; fi
exit $bad
