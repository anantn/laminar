#!/bin/bash
# From a fresh checkout in an archlinux container, as root. A release already has the page.
set -euo pipefail
out=$PWD/out/arch
here=$(dirname "$0")
source "$here/PKGBUILD"
# ffmpeg brings the three libraries whose versions makepkg reads from the viewer.
tools=()
for dep in "${depends[@]}"; do
  if [[ $dep != *.so ]]; then tools+=("${dep%%>*}"); fi
done
if [[ ! -s clients/web/web/laminar.wasm ]]; then tools+=(clang llvm); fi
pacman -Syu --needed --noconfirm base-devel "${makedepends[@]/cargo/rustup}" "${tools[@]}"

# Keep makepkg's clone and its copies of the sources outside the checkout.
useradd -m -d /build builder
work=/build/packages
mkdir "$work"
cp "$here"/{PKGBUILD,laminar.install} "$work"
cp -a . /build/source
chown -R builder /build
export LAMINAR_RELEASE=/build/source
cd "$LAMINAR_RELEASE"
if [[ ! -s clients/web/web/laminar.wasm ]]; then
  runuser -u builder -- rustup target add wasm32-wasip1
  runuser -u builder -- bash clients/web/build.sh
fi
cd "$work"
runuser -u builder -- makepkg --noconfirm

# Check the files as shipped, after stripping.
cd "$LAMINAR_RELEASE"
version=$(bash tools/version.sh)
mkdir -p "$out" "$work/unpacked"
file=laminar-desktop-$version-1-x86_64.pkg.tar.zst
bsdtar -xf "$work/$file" -C "$work/unpacked" usr
cp "$work/$file" "$out/"
bsdtar -xOf "$work/$file" .PKGINFO >"$work/info"
for so in libavcodec libavutil libswscale; do
  grep -E "^depend = (lib:)?$so\.so[=.][0-9]+" "$work/info"
done
lib=$work/unpacked/usr/lib/laminar
runuser -u builder -- python3 tools/source.py --expect HEAD "$lib"/laminar-* "$work/unpacked/usr/bin/laminar-viewer"
if [[ -s tools/updates/public.key ]]; then grep -Fx "$version" "$lib/version"; fi
python3 - "$lib"/laminar-* <<'PYTHON'
from pathlib import Path
import sys
page = Path("clients/web/web/laminar.wasm").read_bytes()
for host in sys.argv[1:]:
    if page not in Path(host).read_bytes():
        sys.exit(f"{host} has no page for browsers")
PYTHON
