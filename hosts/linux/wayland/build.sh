#!/bin/bash
# From the workspace root, after the X11 host's build.sh or with LIB=path/to/liblaminar_live.a.
# Needs wayland-scanner and the headers of libwayland, libxkbcommon, libpipewire, libei (1.1 or newer for separate displays) and libsystemd besides that one's.
set -euo pipefail
dir=${DIR:-target/linux}/wayland here=hosts/linux/wayland
mkdir -p "$dir"
objects=()
for x in "$here"/protocols/*.xml; do
  n=$(basename "$x" .xml)
  wayland-scanner client-header "$x" "$dir/$n.h"
  wayland-scanner private-code "$x" "$dir/$n.c"
  gcc -O2 ${CPPFLAGS:-} -c "$dir/$n.c" -o "$dir/$n.o"
  objects+=("$dir/$n.o")
done
ei=()
if pkg-config --atleast-version=1.1 libei-1.0; then ei=(-DHAVE_LIBEI $(pkg-config --cflags --libs libei-1.0)); fi
pipewire=${PIPEWIRE_CFLAGS:-$(pkg-config --cflags libpipewire-0.3)}
g++ -std=c++20 -O3 -Wall -Wextra ${CPPFLAGS:-} $pipewire -I"$dir" -I"${DIR:-target/linux}" -Icore/live/include "$here/main.cpp" "${objects[@]}" \
  "${LIB:-target/release/liblaminar_live.a}" "${ei[@]}" -lwayland-client -lxkbcommon -lpipewire-0.3 -DLAMINAR_NOTIFICATIONS -lsystemd -lX11 -lXext -l:libXtst.so.6 \
  -l:libpulse.so.0 -ldl -pthread -o "$dir/laminar-wayland"
g++ -std=c++20 -O3 -Wall -Wextra ${CPPFLAGS:-} -I"$dir" -I"${DIR:-target/linux}" -Icore/live/include -I. tests/conform/wayland_capture.cpp "${objects[@]}" \
  -lwayland-client -lX11 -lXext -ldl -pthread -o "$dir/wayland_capture"
