#!/bin/bash
# With "windows", on a Mac where clients/windows/windows.sh has run: out/plane/bench.exe.
# Otherwise it builds out/plane/bench on Linux and runs lent.c, where clients/deck/build.sh has run, with that build's libraries and in the same SDK. How to use it: bench.c
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ ${1:-} == windows ]]; then
  for bin in "$PWD"/out/win/llvm-mingw-*/bin; do export PATH="$bin:$PATH"; done
  sdk=target/desk2/sdk gcc=x86_64-w64-mingw32-gcc
  mkdir -p out/plane
  $gcc -O2 -Wall -I$sdk/include -c tests/plane/bench.c -o out/plane/bench.o
  $gcc -O2 -I$sdk/include -fno-exceptions -fno-rtti -xc++ -c clients/windows/d3d11.cpp -o out/plane/d3d11.o
  exec $gcc -static out/plane/bench.o out/plane/d3d11.o -o out/plane/bench.exe -L$sdk/lib -lSDL3 -lavcodec -lavutil \
    -ld3dcompiler_47 -lole32 -luser32 -lbcrypt -lgdi32 -lwinmm -limm32 -loleaut32 -lversion -luuid -ladvapi32 -lsetupapi -lshell32
fi
cache=${DECK_CACHE:-$HOME/.cache/laminar-deck}
mkdir -p out/plane/lib
cp -P "$cache"/sdk/lib/lib{SDL3,avcodec,avutil,swscale}.so* out/plane/lib/
docker run --rm -v "$PWD:/src" -v "$cache:/cache" -w /src -u "$(id -u):$(id -g)" registry.gitlab.steamos.cloud/steamrt/sniper/sdk:latest \
  bash -c 'for t in "bench tests/plane/bench.c clients/windows/plane.c" "lent tests/plane/lent.c"; do
    set -- $t; name=$1; shift
    gcc -O2 -Wall -I/cache/sdk/include "$@" -o out/plane/$name -L/cache/sdk/lib -lSDL3 -lavcodec -lavutil -lswscale -lxcb -lxcb-present -ldl -lm "-Wl,-rpath,\$ORIGIN/lib" || exit
  done; out/plane/lent'
