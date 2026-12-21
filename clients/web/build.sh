#!/bin/bash
# Build the shared viewer as WebAssembly next to the page. Apple's ar can't
# index WebAssembly objects, so this uses LLVM's, from the Windows toolchain if it is there. Its clang has
# no WebAssembly, so the compiler is the system's.
set -eu
cd "$(dirname "$0")/../.."
ar=$(ls -d "$PWD"/out/win/llvm-mingw-*/bin/llvm-ar 2>/dev/null | tail -1 || true)
export AR_wasm32_wasip1=${AR_wasm32_wasip1:-${ar:-llvm-ar}}
export CC_wasm32_wasip1=${CC_wasm32_wasip1:-/usr/bin/clang}
# Without this, clang on Linux finds the C headers of the computer itself.
export CFLAGS_wasm32_wasip1=${CFLAGS_wasm32_wasip1:--nostdlibinc}
CARGO_TARGET_DIR=target/web nice -n 15 cargo rustc --locked -q -p laminar-live --lib \
  --crate-type cdylib --target wasm32-wasip1 --release -j4 -- -C strip=symbols
cp target/web/wasm32-wasip1/release/laminar_live.wasm clients/web/web/laminar.wasm
