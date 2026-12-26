#!/bin/bash
# fetch.sh sparkle | winsparkle: the library that installs updates, in exactly the version we tried. Prints its folder.
set -euo pipefail
cd "$(dirname "$0")/../.."
case $1 in
  sparkle) url=https://github.com/sparkle-project/Sparkle/releases/download/2.11.1/Sparkle-2.11.1.tar.xz
    sum=d1ab0b72bb04127d1bc3c530a65521a69399149c772d18937e4b5a18a73ade98 in= ;;
  winsparkle) url=https://github.com/vslavik/winsparkle/releases/download/v0.9.4/WinSparkle-0.9.4.zip
    sum=6037df37fc263bd1650a1c4949681a9d40ffe991d01f35892a406cb5d103c976 in=/WinSparkle-0.9.4 ;;
  *) exit 2 ;;
esac
to=$PWD/target/updates/${url##*/}
if [[ ! -d $to.d ]]; then
  rm -rf "$to.part"
  mkdir -p "$to.part"
  curl --retry 5 -fLsS "$url" -o "$to"
  echo "$sum  $to" | shasum -a 256 -c - >/dev/null
  if [[ $to == *.zip ]]; then unzip -qo "$to" -d "$to.part"; else tar -xJf "$to" -C "$to.part"; fi
  mv "$to.part" "$to.d"
fi
echo "$to.d$in"
