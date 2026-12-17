#!/bin/bash
# From the workspace root, with LLVM-MinGW on PATH: build the controller tests.
# pad-test.exe touches nothing. pad-live-test.exe plugs a real virtual
# controller into Windows for a few seconds.
set -euo pipefail
out=${1:-out/win}
mkdir -p "$out"
for live in "" -live; do
  x86_64-w64-mingw32-g++ -std=c++20 -O2 -Wall -Wextra -static -s ${live:+-DLIVE} -Ihosts/windows -Icore/live/include \
    hosts/windows/pad_test.cpp -lcfgmgr32 -luser32 -lhid -lsetupapi -o "$out/pad$live-test.exe"
done
