#!/bin/bash
# Cross-build a single PE using LLVM-MinGW from hosts/windows/build.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${OUT:-out/runs/desk2}
mkdir -p "$out" target/desk2
for bin in "$PWD"/out/win/llvm-mingw-*/bin; do export PATH="$bin:$PATH"; done
export SDL3_DIR="$PWD/target/desk2/sdk" FFMPEG_DIR="$PWD/target/desk2/sdk"
triple=x86_64-w64-mingw32
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$PWD/out/win/lib -L native=$SDL3_DIR/lib"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=$triple-gcc
export CC_x86_64_pc_windows_gnu=$triple-gcc CXX_x86_64_pc_windows_gnu=$triple-g++ AR_x86_64_pc_windows_gnu=$triple-ar
(
cd target/desk2
if [[ ! -f sdk/lib/libavcodec.a || ! -f sdk/fast-ready ]]; then
  if [[ ! -d ffmpeg-8.1 ]]; then
    curl --retry 5 -fLsS https://ffmpeg.org/releases/ffmpeg-8.1.tar.xz -o ffmpeg.tar.xz
    echo 'b072aed6871998cce9b36e7774033105ca29e33632be5b6347f3206898e0756a  ffmpeg.tar.xz' | shasum -a 256 -c -
    tar -xJf ffmpeg.tar.xz
  fi
  (cd ffmpeg-8.1
  make distclean >/dev/null 2>&1 || true
  # Without its assembly (nasm) FFmpeg decodes several times slower on the
  # processor, which does it where the graphics card can't.
  nasm=$(command -v nasm) || { echo "nasm is missing" >&2; exit 1; }
  ./configure --prefix="$FFMPEG_DIR" --target-os=mingw32 --arch=x86_64 --cross-prefix=$triple- \
    --disable-autodetect --x86asmexe="$nasm" --disable-programs --disable-doc --disable-debug \
    --disable-everything --disable-network --disable-avfilter --disable-avdevice --disable-avformat \
    --disable-swresample --disable-swscale --enable-d3d11va --enable-decoder=h264,hevc,av1 \
    --enable-hwaccel=h264_d3d11va,hevc_d3d11va,av1_d3d11va,h264_d3d11va2,hevc_d3d11va2,av1_d3d11va2
  make -j6 install && touch ../sdk/fast-ready)
fi
# SDL's D3D11 swap chain gets three buffers instead of two: showing the
# newest picture at the next refresh without tearing (--present=next) then
# never waits for the previous one to flip. Tearing presents don't change.
if [[ ! -f sdk/lib/sdl-three-buffers ]]; then
  if [[ ! -d SDL3-3.4.22 ]]; then
    curl --retry 5 -fLsS https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22.tar.gz -o sdl.tar.gz
    echo '60311d7eb782ba4db8dcf29c01c25e04071973a464a31dd96016dcdbe3ec9427  sdl.tar.gz' | shasum -a 256 -c -
    tar -xzf sdl.tar.gz
  fi
  d3d=SDL3-3.4.22/src/render/direct3d11/SDL_render_d3d11.c
  sed -i.orig 's/swapChainDesc.BufferCount = 2;.*/swapChainDesc.BufferCount = 3; \/\/ Laminar: one for the newest picture while one waits/' "$d3d"
  grep -q 'BufferCount = 3;' "$d3d"
  cmake -S SDL3-3.4.22 -B sdl -G Ninja -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
    -DCMAKE_C_COMPILER=$triple-gcc -DCMAKE_RC_COMPILER=$triple-windres -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$SDL3_DIR" -DSDL_SHARED=OFF -DSDL_STATIC=ON -DSDL_TEST_LIBRARY=OFF
  cmake --build sdl --target install -j6
  touch sdk/lib/sdl-three-buffers
fi
)
# cargo keeps a copy of SDL inside sdl3-sys and doesn't see that it was rebuilt.
sys=target/x86_64-pc-windows-gnu/release/build/sdl3-sys
if [[ -d $sys && -n $(find $sys -name '*.rlib' ! -newer "$SDL3_DIR/lib/libSDL3.a") ]]; then
  cargo clean --locked --release --target x86_64-pc-windows-gnu -p sdl3-sys
fi
cargo build --locked --release --target x86_64-pc-windows-gnu -p laminar-desktop
cp target/x86_64-pc-windows-gnu/release/laminar-desktop.exe "$out/laminar-viewer.exe"
tools/strip-windows.sh "$out/laminar-viewer.exe"
cp clients/windows/*.cmd "$out/"
