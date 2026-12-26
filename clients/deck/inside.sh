#!/bin/bash
# Runs inside the sniper SDK container (see build.sh). /cache persists.
# Builds SDL3 and FFmpeg as shared libraries into a bundle with the viewer:
# out/deck/laminar/{laminar-deck, lib/}. glibc 2.31 (sniper) runs on SteamOS.
set -euo pipefail
export CARGO_HOME=/cache/cargo RUSTUP_HOME=/cache/rustup PATH=/cache/cargo/bin:$PATH
if ! command -v rustup >/dev/null; then
  curl --retry 5 -fsSL https://sh.rustup.rs -o /cache/rustup-init.sh
  sh /cache/rustup-init.sh -y --no-modify-path --profile minimal --default-toolchain none
fi
sdk=/cache/sdk
mkdir -p /cache/build "$sdk"
cd /cache/build
if [[ ! -f $sdk/lib/libSDL3.so ]]; then
  if [[ ! -d SDL3-3.4.22 ]]; then
    curl --retry 5 -fLsS https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22.tar.gz -o sdl.tar.gz
    echo '60311d7eb782ba4db8dcf29c01c25e04071973a464a31dd96016dcdbe3ec9427  sdl.tar.gz' | sha256sum -c -
    tar -xzf sdl.tar.gz
  fi
  cmake -S SDL3-3.4.22 -B sdl -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$sdk" \
    -DCMAKE_INSTALL_LIBDIR=lib -DSDL_SHARED=ON -DSDL_STATIC=OFF -DSDL_TEST_LIBRARY=OFF
  cmake --build sdl --target install -j"$(nproc)"
fi
if [[ ! -f $sdk/include/ffnvcodec/dynlink_loader.h ]]; then
  # Headers only, for decoding on NVIDIA cards; the driver's libraries are loaded at run time.
  if [[ ! -d nv-codec-headers-13.0.19.0 ]]; then
    curl --retry 5 -fLsS https://github.com/FFmpeg/nv-codec-headers/releases/download/n13.0.19.0/nv-codec-headers-13.0.19.0.tar.gz -o nvh.tar.gz
    echo '13da39edb3a40ed9713ae390ca89faa2f1202c9dda869ef306a8d4383e242bee  nvh.tar.gz' | sha256sum -c -
    tar -xzf nvh.tar.gz
  fi
  make -C nv-codec-headers-13.0.19.0 PREFIX="$sdk" install
fi
if [[ ! -f $sdk/ffmpeg-asm-nvdec ]]; then
  # FFmpeg's assembly code decodes several times as fast on the processor, and needs nasm, which the SDK lacks.
  if [[ ! -x nasm/usr/bin/nasm ]]; then
    curl --retry 5 -fLsS https://archive.debian.org/debian/pool/main/n/nasm/nasm_2.15.05-1_amd64.deb -o nasm.deb
    echo 'c860caec653b865d5b83359452d97b11f1b3ba5b18b07cac554cf72550b3bfc9  nasm.deb' | sha256sum -c -
    dpkg-deb -x nasm.deb nasm
  fi
  if [[ ! -d ffmpeg-8.1 ]]; then
    curl --retry 5 -fLsS https://ffmpeg.org/releases/ffmpeg-8.1.tar.xz -o ffmpeg.tar.xz
    echo 'b072aed6871998cce9b36e7774033105ca29e33632be5b6347f3206898e0756a  ffmpeg.tar.xz' | sha256sum -c -
    tar -xJf ffmpeg.tar.xz
  fi
  (cd ffmpeg-8.1
  make distclean >/dev/null 2>&1 || true
  export PKG_CONFIG_PATH=$sdk/lib/pkgconfig:${PKG_CONFIG_PATH:-}
  ./configure --prefix="$sdk" --libdir="$sdk/lib" --enable-shared --disable-static --enable-pic \
    --disable-autodetect --enable-vaapi --enable-libdrm --enable-ffnvcodec --enable-cuda --enable-nvdec --x86asmexe="$PWD/../nasm/usr/bin/nasm" \
    --disable-programs --disable-doc --disable-debug --disable-everything \
    --disable-network --disable-avfilter --disable-avdevice --disable-avformat --disable-swresample \
    --enable-swscale --enable-decoder=h264,hevc --enable-hwaccel=h264_vaapi,hevc_vaapi,h264_nvdec,hevc_nvdec
  make -j"$(nproc)" install)
  touch "$sdk/ffmpeg-asm-nvdec"
fi
cd /src
export SDL3_DIR=$sdk FFMPEG_DIR=$sdk PKG_CONFIG_PATH=$sdk/lib/pkgconfig CARGO_TARGET_DIR=/cache/target
# FFmpeg needs a few system libraries even where the processor decodes, and not every computer has them. The viewer names
# them itself, so that its own search order holds: the bundle, the system's folders, and last our spare copies.
spare="libva.so.2 libva-drm.so.2 libdrm.so.2 libxcb-present.so.0"
export RUSTFLAGS='-C link-arg=-Wl,-rpath,$ORIGIN/lib:/usr/lib/x86_64-linux-gnu:/usr/lib64:/usr/lib:$ORIGIN/lib/spare'
for l in $spare; do RUSTFLAGS+=" -C link-arg=-Wl,--no-as-needed,-l:$l"; done
cargo build --locked --release -p laminar-desktop
dest=out/deck/laminar
rm -rf "$dest" && mkdir -p "$dest/lib/spare"
for l in $spare; do cp -L "/usr/lib/x86_64-linux-gnu/$l" "$dest/lib/spare/"; done
cp /cache/target/release/laminar-desktop "$dest/laminar-deck"
cp -P "$sdk"/lib/libSDL3.so* "$sdk"/lib/libav{codec,util}.so* "$sdk"/lib/libswscale.so* "$dest/lib/"
echo "built $dest"
