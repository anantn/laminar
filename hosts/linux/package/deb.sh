#!/bin/bash
# Ubuntu 24.04, Debian 13 and newer: out/linux/laminar-desktop_VERSION_amd64.deb
# From the workspace root on Ubuntu 24.04, after both hosts and clients/deck/build.sh.
# With LAMINAR_SPEECH it also brings dictation (tools/speech.sh). Needs dpkg-dev.
set -euo pipefail
here=hosts/linux/package root=$PWD/target/linux/deb/root
viewer=$root/usr/lib/laminar/viewer
if [[ ! -x out/deck/laminar/laminar-deck ]]; then
  echo "Missing out/deck/laminar. Run bash clients/deck/build.sh first." >&2
  exit 1
fi
version=$(bash tools/version.sh)
version=$version+$(TZ=UTC git log -1 --date=format-local:%Y%m%d.%H%M --format=%cd)
rm -rf target/linux/deb && mkdir -p "$root/DEBIAN" out/linux target/linux/deb/debian
bash hosts/linux/login/build.sh
bash $here/files.sh "$root"
cp -a out/deck/laminar "$viewer"
strip --strip-unneeded "$viewer/laminar-deck"
ln -s ../lib/laminar/viewer/laminar-deck "$root/usr/bin/laminar-viewer"
install -Dm644 LICENSE "$root/usr/share/doc/laminar-desktop/copyright"
python3 tools/notices.py "$root/usr/share/doc/laminar-desktop/THIRD-PARTY.txt" x86_64-unknown-linux-gnu

# The viewer also names the spare libraries. A copy on the build machine mustn't make one required.
needs=$(
  cd target/linux/deb
  printf 'Source: laminar-desktop\n\nPackage: laminar-desktop\nArchitecture: amd64\n' >debian/control
  for so in "$viewer"/lib/*.so.* "$viewer"/lib/spare/*.so.*; do
    basename "$so"
  done | sed -nE 's/^(.+)\.so\.([0-9]+)$/\1 \2 laminar-desktop/p' >debian/shlibs.local
  dpkg-shlibdeps -O -xlaminar-desktop -l"$viewer/lib" -l"$viewer/lib/spare" \
    "$root"/usr/{lib,libexec}/laminar/laminar-* "$viewer/laminar-deck" "$viewer"/lib/*.so |
    sed -n 's/^shlibs:Depends=//p'
)
[[ -n $needs ]]
if [[ -f $root/usr/lib/laminar/speech-0.6.0/libggml-vulkan.so ]]; then needs+=", libvulkan1"; fi
# SDL opens these when it knows the desktop. The hosts already link X11, Wayland, xkbcommon, PulseAudio and PipeWire.
needs+=", libx11-xcb1, libxcursor1, libxi6, libxrandr2, libxss1, libwayland-cursor0, libwayland-egl1, libegl1, libgl1"
cat >"$root/DEBIAN/control" <<T
Package: laminar-desktop
Version: $version
Architecture: amd64
Maintainer: The Laminar authors <hello@laminardesktop.org>
Conflicts: laminar-host
Replaces: laminar-host
Provides: laminar-host
Depends: $needs, systemd, pkexec, sudo, xkb-data, x11-xserver-utils, pulseaudio-utils, curl
Recommends: libopenh264-8 | libopenh264-7, xcvt, iproute2, libva-drm2, libdecor-0-0, libgles2, libasound2t64 | libasound2, libdbus-1-3, libudev1
Suggests: nvidia-settings
Section: net
Priority: optional
Homepage: https://github.com/anantn/laminar
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Description: Use another computer or share this desktop with your own devices
 Open Laminar to use another computer. Run "laminar" in a terminal
 to share this computer's screen on X11 or Wayland.
T
cat >"$root/DEBIAN/postinst" <<'T'
#!/bin/sh
set -e
[ "$1" = configure ] || exit 0
systemd-sysusers laminar-login.conf
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  if systemctl is-enabled --quiet laminar-login.service; then systemctl restart laminar-login.service; fi
fi
if [ -d /run/udev ]; then
  # Until these are loaded, their devices don't exist for udev, and the rules that open them for controllers
  # would count only after a restart.
  modprobe -qa uinput uhid || true
  udevadm control --reload || true
  udevadm trigger --subsystem-match=misc || true
fi
if [ -z "$2" ]; then
  echo "Open Laminar or run laminar-viewer to use another computer."
  echo "To share this computer, run laminar in a terminal."
fi
echo "If sharing is on, Laminar usually switches to the new version automatically when no device is connected. To switch now, run laminar."
T
cat >"$root/DEBIAN/prerm" <<'T'
#!/bin/sh
set -e
case "$1" in
  upgrade) if [ -d /run/systemd/system ]; then systemctl stop laminar-login.service; fi ;;
  remove|deconfigure) /usr/libexec/laminar/laminar-login allow remove ;;
esac
T
cat >"$root/DEBIAN/postrm" <<'T'
#!/bin/sh
set -e
if [ "$1" = purge ] && [ -d /var/lib/laminar/login ]; then
  # Never walk a leftover account directory, even to find a mount.
  login=/var/lib/laminar/login
  rm -f "$login/locked.key" "$login/linux.json" "$login/writing"
  rmdir "$login/Paired" "$login" 2>/dev/null || true
fi
if [ -d /run/systemd/system ]; then systemctl daemon-reload; fi
T
chmod 755 "$root"/DEBIAN/{postinst,prerm,postrm}
dpkg-deb --root-owner-group -Zxz -b "$root" "out/linux/laminar-desktop_${version}_amd64.deb"
