#!/bin/bash
# From the workspace root. Same pinned header as hosts/windows/build.sh.
set -euo pipefail
dir=target/linux
mkdir -p "$dir"
if [[ ! -f "$dir/nvEncodeAPI.h" ]]; then
  curl --retry 5 -fsSL https://raw.githubusercontent.com/FFmpeg/nv-codec-headers/n13.0.19.0/include/ffnvcodec/nvEncodeAPI.h -o "$dir/nvEncodeAPI.h"
fi
echo "4fe4094541ef0f8a13249d97a8692dc5f835a6e9dd42eeadb3e2f7321d54dc7e  $dir/nvEncodeAPI.h" | sha256sum -c -
# OpenH264's interface (BSD). The library itself is the system's, loaded at run time.
mkdir -p "$dir/wels"
while read -r sum name; do
  [[ -f "$dir/wels/$name" ]] || curl --retry 5 -fsSL "https://raw.githubusercontent.com/cisco/openh264/v2.7.0/codec/api/wels/$name" -o "$dir/wels/$name"
  echo "$sum  $dir/wels/$name" | sha256sum -c -
done <<'EOF'
21f29b20c24f7c7946f2e243d0bc2532fb3542f6c28af338209477e70d9036c9 codec_api.h
a40581a24263866dca19911928f7bc4eb354ff78d9dd56dbf0f55fc4fd923726 codec_app_def.h
f974d269b5935e8dc7265b8bfc02f60e5185b4d6165d30541d2758a4506f1979 codec_def.h
7064ce53c15b1ed4295740a01293865c3306c23845562fe40bb11c1cea481f36 codec_ver.h
EOF
# Intel and AMD hardware encoding needs the libva headers at build time.
if ! echo '#include <va/va_enc_hevc.h>' | g++ ${CPPFLAGS:-} -E -xc++ - >/dev/null 2>&1; then
  if [[ -z ${NVIDIA_ONLY:-} ]]; then
    echo "error: no libva headers (libva-dev). NVIDIA_ONLY=1 builds a host for NVIDIA cards alone." >&2
    exit 1
  fi
  echo "No libva headers: this build needs an NVIDIA card"
fi
# The capture's comparison against the plain way. A change it missed would stay on screen.
g++ -std=c++20 -O3 ${CPPFLAGS:-} -I"$dir" -Icore/live/include -I. tests/conform/linux_capture.cpp \
  -lX11 -lXext -ldl -pthread -o "$dir/capture" && "$dir/capture" & check=$!
cargo build --release --locked -p laminar-live --lib
# The packages have libsystemd for Wayland. X11 can also build without it.
bus=()
if pkg-config --exists libsystemd; then bus=(-DLAMINAR_NOTIFICATIONS -lsystemd); fi
g++ -std=c++20 -O3 -Wall -Wextra ${CPPFLAGS:-} -I"$dir" -Icore/live/include hosts/linux/main.cpp \
  target/release/liblaminar_live.a -lX11 -lXext -l:libXtst.so.6 -l:libXfixes.so.3 \
  -l:libpulse.so.0 "${bus[@]}" -ldl -pthread -o "$dir/laminar"
wait $check
