#!/bin/bash
# As root in a fresh Ubuntu 24.04, 26.04 or Debian 13 container: test-deb.sh DESKTOP.deb [HOST.deb]
set -euo pipefail
source "$(dirname "$0")/test-common.sh"
deb=$(realpath "$1")
[[ $(dpkg-deb -f "$deb" Package) == "$name" ]]
dpkg-deb -f "$deb" Depends Recommends
if dpkg-deb -f "$deb" Depends | grep -E 'libsdl3|libav(codec|util)|libswscale|libva[0-9]|libva-drm|libxcb-present|laminar-desktop'; then
  echo "A bundled library became a dependency"
  exit 1
fi
export DEBIAN_FRONTEND=noninteractive
apt-get update -q
owner() { dpkg-query -S "$1" | cut -d: -f1; }
install_deb() { apt-get install -qy -o APT::Install-Recommends=true "$1"; }
install_deb "$deb"
# Ubuntu's container leaves out most of /usr/share/doc.
dpkg-query -L "$name" | while IFS= read -r f; do
  if [[ ! -d $f && $f != /usr/share/doc/* ]]; then echo "$f"; fi
done >"$tmp/files"
check_files
check_programs
[[ -L /usr/bin/laminar-viewer && /usr/bin/laminar-viewer -ef $lib/viewer/laminar-deck ]]
# SDL opens these itself. Check before installing any test tools.
ldconfig -p >"$tmp/cache"
for so in X11 X11-xcb Xcursor Xext Xfixes Xi Xrandr Xss Xtst wayland-client wayland-cursor wayland-egl \
          xkbcommon decor-0 EGL GL GLESv2 asound pulse pipewire-0.3 dbus-1 udev; do
  grep -Fm1 "lib$so.so." "$tmp/cache"
done

# The release test needs no download from a previous release.
stand_in() {
  local dir=$tmp/$1
  mkdir -p "$dir/DEBIAN"
  cp --parents /usr/bin/laminar "$lib"/laminar-* "$unit" "$dir"
  old_menu "$dir"
  touch "$dir/usr/bin/$1.old"
  cat >"$dir/DEBIAN/control" <<T
Package: $1
Version: 0.13
Architecture: amd64
Maintainer: The Laminar authors <hello@laminardesktop.org>
Description: Previous package for the installation test
T
  dpkg-deb -b "$dir" "$dir.deb"
}
stand_in "$name"
if [[ -n ${2:-} ]]; then
  old=$(realpath "$2")
  [[ $(dpkg-deb -f "$old" Package) == laminar-host ]]
else
  stand_in laminar-host
  old=$tmp/laminar-host.deb
fi
apt-get purge -qy "$name"
check_removed
install_deb "$tmp/$name.deb"
install_deb "$deb"
[[ ! -e /usr/bin/$name.old ]]
check_files
apt-get purge -qy "$name"
check_removed
install_deb "$old"
dpkg-query -W -f='${Status}\n' laminar-host | grep -Fx 'install ok installed'
mark_home
install_deb "$deb"
if dpkg-query -W -f='${Status}\n' laminar-host 2>/dev/null | grep -q 'ok installed'; then exit 1; fi
[[ ! -e /usr/bin/laminar-host.old ]]
check_home
check_files

apt-get install -qy --no-install-recommends xvfb x11-utils procps
try_screen
# Through /usr/bin/laminar-viewer, with no help from LD_LIBRARY_PATH, $ORIGIN must be the real folder.
for so in libSDL3.so.0.4.22 libavcodec.so.62.28.100 libavutil.so.60.26.100 libswscale.so.9.5.100; do
  grep -Fm1 "$lib/viewer/lib/$so" "/proc/$viewer/maps"
done
stop
trap - EXIT
apt-get purge -qy "$name"
check_removed
