#!/bin/bash
# The two Windows drivers from their author's own releases, with the signatures that we keep in signed/: drivers.sh DIR
# The author's downloads have the same programs without the SignPath Foundation's signatures, which Windows trusts, so those
# are here. Every file has to match drivers.sha256.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd) to=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
get() { # REPOSITORY TAG FILE FOLDER NAME
  curl --retry 5 -fLsS "https://github.com/Nonary/$1/releases/download/$2/$3.zip" -o "$work/$4.zip"
  mkdir -p "$to/$4"
  for end in dll inf; do unzip -qjo "$work/$4.zip" "*driver/$5.$end" -d "$to/$4"; done
  cp "$here/signed/$5.cat" "$to/$4/"
}
get libvirtualdisplay v1.6.5 libvirtualdisplay-1.6.5-windows-x64 display SunshineVirtualDisplayDriver
get libvirtualgamepad v0.1.0-beta.10 libvirtualgamepad-0.1.0-beta.10-windows-x64 pad VibeshineVhfGamepad
(cd "$to" && shasum -a 256 -c "$here/drivers.sha256" >/dev/null)
