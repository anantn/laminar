#!/bin/bash
# The version, the same in every app and package. People see two numbers, as in 0.10, and each release raises the second by one:
# 0.10, 0.11 … 0.99, then 1.0, 1.1 … 1.9, 1.10. They are whole numbers and no decimals, so there is no 1.01.
#   version.sh          prints it, from Cargo.toml, which alone needs a third number and always says 0 there
#   version.sh 0.11     sets it wherever a file has to have it written down
#   version.sh check    exit 1 if one of those files says another
# Everything else asks this script as it is built. What tells one build from another is the commit's time (CFBundleVersion,
# versionCode), and no two computers compare versions with each other.
set -euo pipefail
cd "$(dirname "$0")/.."
now=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\)\.0"$/\1/p' Cargo.toml | head -1)
[[ -n $now ]] || { echo "Cargo.toml has no version like 0.10.0" >&2; exit 1; }
# FILE, then what stands before and after the version there, with N for 0.10 and C for 0,10.
places() {
  cat <<'T'
Cargo.toml|^version = "|N|.0"$
clients/windows/app/Laminar.csproj|<Version>|N|</Version>
clients/windows/ui/laminar.rc|^FILEVERSION |C|,0,0$
clients/windows/ui/laminar.rc|^PRODUCTVERSION |C|,0,0$
clients/windows/ui/laminar.rc|"FileVersion", "|N|"$
clients/windows/ui/laminar.rc|"ProductVersion", "|N|"$
hosts/linux/package/arch/PKGBUILD|^pkgver=|N|.r0.g0000000$
README.md|/download/v|N|/Laminar-
README.md|/Laminar-|N|.dmg
README.md|/Laminar-|N|-Setup.exe
README.md|/download/v|N|/laminar-host_
README.md|/laminar-host_|N|_amd64.deb
README.md|/download/v|N|/laminar-host-
README.md|/laminar-host-|N|-1-x86_64.pkg.tar.zst
README.md|/download/v|N|/laminar-viewer-
README.md|/laminar-viewer-|N|-1-x86_64.pkg.tar.zst
T
}
# Our own packages in Cargo.lock, which the builds don't change themselves.
lock() { perl -0pe 's/(name = "(?:laminar-[^"]*|audio)"\nversion = ")[^"]*(")/${1}'"$1"'.0$2/g' Cargo.lock; }
case ${1:-} in
"") echo "$now" ;;
check)
  bad=0
  while IFS='|' read -r file before form after; do
    want=$now; if [[ $form == C ]]; then want=${now/./,}; fi
    grep -q -- "$before${want//./\\.}${after//./\\.}" "$file" || { echo "$file doesn't say $want after ${before#^}: tools/version.sh $now" >&2; bad=1; }
  done < <(places)
  lock "$now" | cmp -s - Cargo.lock || { echo "Cargo.lock has another version: tools/version.sh $now" >&2; bad=1; }
  exit $bad ;;
*)
  [[ $1 =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo "A version is two whole numbers, as in 0.11" >&2; exit 2; }
  major=${1%.*} minor=${1#*.}
  ((major > ${now%.*} || (major == ${now%.*} && minor >= ${now#*.}))) || { echo "$1 is older than $now, and nobody would get it" >&2; exit 2; }
  while IFS='|' read -r file before form after; do
    to=$1; if [[ $form == C ]]; then to=${1/./,}; fi
    BEFORE=$before AFTER=${after//./\\.} TO=$to perl -i -pe 's/($ENV{BEFORE})[0-9.,]*?($ENV{AFTER})/$1$ENV{TO}$2/' "$file"
  done < <(places)
  lock "$1" >Cargo.lock.new && mv Cargo.lock.new Cargo.lock
  exec bash "$0" check ;;
esac
