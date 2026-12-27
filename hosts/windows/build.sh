#!/bin/bash
# Run from the workspace root. Requires LLVM-MinGW and CMake 3 on PATH.
set -euo pipefail
dir="$PWD/out/win"
mkdir -p "$dir/lib"
if [ ! -f "$dir/nvEncodeAPI.h" ]; then
 curl --retry 5 -fLsS https://raw.githubusercontent.com/FFmpeg/nv-codec-headers/n13.0.19.0/include/ffnvcodec/nvEncodeAPI.h -o "$dir/nvEncodeAPI.h"
fi
echo "4fe4094541ef0f8a13249d97a8692dc5f835a6e9dd42eeadb3e2f7321d54dc7e  $dir/nvEncodeAPI.h" | shasum -a 256 -c -
root=$(dirname "$(command -v x86_64-w64-mingw32-gcc)")/..
cp "$root"/x86_64-w64-mingw32/lib/libunwind.a "$dir/lib/libgcc_eh.a"
cp "$root"/lib/clang/*/lib/windows/libclang_rt.builtins-x86_64.a "$dir/lib/libgcc.a"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$dir/lib"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
cargo build --locked --release --target x86_64-pc-windows-gnu -p laminar-live --lib
# The service for locked screens. The app brings it, and starts it when a device is let in.
cargo build --locked --release --target x86_64-pc-windows-gnu -p laminar-keeper --bins
bash hosts/windows/locked/bring.sh target/x86_64-pc-windows-gnu/release
cp target/x86_64-pc-windows-gnu/release/laminar-{keeper,door,allow}.exe "$dir/"
tools/strip-windows.sh "$dir"/laminar-{keeper,door,allow}.exe # before the setup below notes laminar-allow.exe's hash
x86_64-w64-mingw32-windres -I clients/windows/ui clients/windows/ui/laminar.rc -O coff -o "$dir/laminar.res.o"
x86_64-w64-mingw32-windres -I clients/windows/ui -I hosts/windows hosts/windows/host.rc -O coff -o "$dir/host.res.o"
fixture=
if [[ ${FIXTURE:-0} == 1 ]]; then fixture=-DFIXTURE; fi
x86_64-w64-mingw32-g++ -std=c++20 -O3 $fixture -Wall -Wextra -static -I"$dir" -Icore/live/include hosts/windows/main.cpp "$dir/host.res.o" \
 target/x86_64-pc-windows-gnu/release/liblaminar_live.a -ldnsapi -lversion -liphlpapi -lcfgmgr32 -lsetupapi -lruntimeobject -ldwmapi -lgdi32 -ld3d11 -ld3d12 -ldxgi -ld3dcompiler -lole32 -loleaut32 -luuid -lmfuuid -lnewdev -lwinmm -lcrypt32 -lbcrypt -luserenv -lwtsapi32 -lws2_32 -lntdll -ldbghelp -lsynchronization -Wl,--dependent-load-flag=0x800 -o "$dir/laminar.exe"
tools/strip-windows.sh "$dir/laminar.exe"
x86_64-w64-mingw32-g++ -std=c++20 -Os -Wall -Wextra -static -s -Icore/live/include hosts/windows/guard.cpp "$dir/laminar.res.o" -ldwmapi -lcfgmgr32 -lole32 -Wl,--dependent-load-flag=0x800 -o "$dir/laminar-guard.exe"
# Signatures come later. Neither program may change again after this, and each needs a manifest inside.
allow=$(python3 tools/installer/pe.py pin "$dir/laminar-allow.exe")
host=$(python3 tools/installer/pe.py pin "$dir/laminar.exe")
# The one program that asks for an administrator, by its name in Windows' question.
x86_64-w64-mingw32-windres -I clients/windows/ui -I hosts/windows hosts/windows/setup.rc -O coff -o "$dir/setup.res.o"
x86_64-w64-mingw32-g++ -std=c++20 -Os -Wall -Wextra -static -s -municode hosts/windows/setup.cpp "$dir/setup.res.o" \
  "-DALLOW_IMAGE=$allow" "-DHOST_IMAGE=$host" -lbcrypt \
  -Wl,--dependent-load-flag=0x800 -o "$dir/Laminar Setup.exe"
