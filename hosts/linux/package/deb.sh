#!/bin/bash
# The hosts for X11 and Wayland as a package for Ubuntu 24.04, Debian 13 and newer: out/linux/laminar-host_VERSION_amd64.deb
# From the workspace root on Ubuntu 24.04, after hosts/linux/build.sh and hosts/linux/wayland/build.sh.
# With LAMINAR_SPEECH it also brings dictation (tools/speech.sh). Needs dpkg-dev.
set -euo pipefail
here=hosts/linux/package root=$PWD/target/linux/deb/root
version=$(bash tools/version.sh)
version=$version+$(TZ=UTC git log -1 --date=format-local:%Y%m%d.%H%M --format=%cd)
rm -rf target/linux/deb && mkdir -p "$root/DEBIAN" out/linux target/linux/deb/debian
bash $here/files.sh "$root"
install -Dm644 LICENSE "$root/usr/share/doc/laminar-host/copyright"
python3 tools/notices.py "$root/usr/share/doc/laminar-host/THIRD-PARTY.txt" x86_64-unknown-linux-gnu
# Which packages have the libraries that the programs were linked with.
printf 'Source: laminar-host\n\nPackage: laminar-host\nArchitecture: amd64\n' >target/linux/deb/debian/control
needs=$(cd target/linux/deb && dpkg-shlibdeps -O "$root"/usr/lib/laminar/laminar-* 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
cat >"$root/DEBIAN/control" <<T
Package: laminar-host
Version: $version
Architecture: amd64
Maintainer: The Laminar authors <hello@laminardesktop.org>
Depends: $needs, x11-xserver-utils, pulseaudio-utils, curl
Recommends: libopenh264-8 | libopenh264-7, xcvt, iproute2
Suggests: nvidia-settings
Section: net
Priority: optional
Homepage: https://github.com/anantn/laminar
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Description: Share this computer's screen with your own devices
 Laminar streams this desktop, for work and for games, to its viewers on Mac,
 iPhone, iPad, Apple TV, Windows, Linux, Steam Deck, Android and in a browser.
 Run "laminar" on the desktop you want to share.
T
cat >"$root/DEBIAN/postinst" <<'T'
#!/bin/sh
set -e
[ "$1" = configure ] || exit 0
if [ -d /run/udev ]; then
  # Until these are loaded, their devices don't exist for udev, and the rules that open them for controllers
  # would count only after a restart.
  modprobe -qa uinput uhid || true
  udevadm control --reload || true
  udevadm trigger --subsystem-match=misc || true
fi
if [ -z "$2" ]; then
  echo "Run laminar in a terminal on the desktop you want to share."
elif dpkg --compare-versions "$2" lt 0.12; then
  echo "If this computer is shared, run laminar once, so that it changes to the new version. That ends a session."
else
  echo "If this computer is shared, it changes to the new version by itself when no device is connected."
fi
T
chmod 755 "$root/DEBIAN/postinst"
dpkg-deb --root-owner-group -Zxz -b "$root" "out/linux/laminar-host_${version}_amd64.deb"
