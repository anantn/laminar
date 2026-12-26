#!/bin/bash
# files.sh DEST: the hosts and the files common to both packages. Each brings its own viewer.
# From the workspace root, after hosts/linux/build.sh and hosts/linux/wayland/build.sh.
set -euo pipefail
here=hosts/linux/package root=$1
install -Dm755 target/linux/laminar "$root/usr/lib/laminar/laminar-host"
install -Dm755 target/linux/wayland/laminar-wayland "$root/usr/lib/laminar/laminar-wayland"
strip --strip-unneeded "$root"/usr/lib/laminar/laminar-*
install -Dm755 $here/laminar "$root/usr/bin/laminar"
# Only the release's own package looks for a newer one (docs/updates.md).
if [ "${UPDATES:-}" = 1 ] && [ -s tools/updates/public.key ]; then
  bash tools/version.sh | install -Dm644 /dev/stdin "$root/usr/lib/laminar/version"
fi
install -Dm644 $here/laminar.service "$root/usr/lib/systemd/user/laminar.service"
install -Dm644 $here/50-laminar.preset "$root/usr/lib/systemd/user-preset/50-laminar.preset"
install -Dm644 $here/60-laminar.rules "$root/usr/lib/udev/rules.d/60-laminar.rules"
install -Dm644 $here/com.dreambard.laminar.host.desktop "$root/usr/share/applications/com.dreambard.laminar.host.desktop"
install -Dm644 clients/deck/flatpak/icon-256.png "$root/usr/share/icons/hicolor/256x256/apps/com.dreambard.laminar.host.png"
sed 's/^Exec=.*/Exec=laminar-viewer/' clients/deck/flatpak/com.dreambard.laminar.desktop |
  install -Dm644 /dev/stdin "$root/usr/share/applications/com.dreambard.laminar.desktop"
install -Dm644 clients/deck/flatpak/icon-256.png "$root/usr/share/icons/hicolor/256x256/apps/com.dreambard.laminar.png"
tools/speech.sh linux "$root/usr/lib/laminar/speech-0.6.0"
