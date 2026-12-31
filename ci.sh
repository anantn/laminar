#!/bin/bash
# Everything that can be checked on one Mac:
#   ./ci.sh [scripts rust windows apple swift simulator]    all six when none is named
#   ./ci.sh simulator --recheck-goldens               compares the last recordings only
# Local only. Requires Xcode 27, Rust Apple and Windows targets, LLVM-MinGW,
# CMake 3, cbindgen 0.29.2 and an available Duo simulator. PROFILE optionally signs the iOS app.
# scripts and rust also run on Linux. GitHub runs scripts, rust and swift for every pull request.
# The simulator part installs and starts a viewer; the others only build and test.
set -euo pipefail
cd "$(dirname "$0")"
for bin in "$PWD"/out/win/llvm-mingw-*/bin; do
  if [[ -d "$bin" ]]; then PATH="$PATH:$bin"; fi
done
export PATH
unset FIXTURE EMULATE SIM_ONLY
recheck=
parts=
for arg; do
  case $arg in
    --recheck-goldens) recheck=1;;
    scripts|rust|windows|apple|swift|simulator) parts+=" $arg";;
    *) sed -n '2,4s/^# *//p' "$0"; exit 2;;
  esac
done
part() { [[ -z $parts || " $parts " == *" $1 "* ]] && echo "== $1"; }
mkdir -p target/ci
if part scripts; then
  tools/header.sh --check
  python3 tools/lines.py
  tools/python-tests.sh
  python3 tests/conform/linux_package.py
  if [[ $(uname -s) == Linux ]]; then
    g++ -std=c++20 -pthread tests/conform/linux_renew.cpp -o target/ci/linux-renew
    target/ci/linux-renew
  fi
fi
if part rust; then
  cargo test --locked --release -p laminar-live --lib conform::
  cargo test --locked --release --workspace
  cargo test --locked --release -p laminar-harness --example relay
fi
if part windows; then
  bash hosts/windows/build.sh
  x86_64-w64-mingw32-g++ -std=c++20 -Icore/live/include -fsyntax-only hosts/windows/*_test.cpp
fi
if part apple; then
  bash hosts/mac/host.sh
  IOS_OUT="$PWD/target/ci" bash clients/apple/ios.sh
  bash clients/apple/apple.sh tvos
  bash clients/apple/apple.sh macos
fi
if part swift; then
  bash clients/apple/check.sh
  cargo build --locked --release -p laminar-live
  xcrun clang -fobjc-arc -c hosts/mac/Virtual.m -o target/release/Virtual.o
  xcrun swiftc -parse-as-library -import-objc-header core/live/include/Live.h \
    hosts/mac/Desktop.swift clients/apple/Viewport.swift hosts/mac/DesktopTests.swift target/release/liblaminar_live.a -o target/ci/desktop
  target/ci/desktop
  xcrun swiftc -parse-as-library hosts/mac/KeyFilter.swift hosts/mac/KeyFilterTests.swift -o target/ci/key-filter
  target/ci/key-filter
  xcrun swiftc -parse-as-library -import-objc-header core/live/include/Live.h hosts/mac/PairingTests.swift target/release/liblaminar_live.a -o target/ci/pairing
  target/ci/pairing
  xcrun swiftc -parse-as-library hosts/mac/ListChange.swift hosts/mac/ListChangeTests.swift -o target/ci/list-change
  target/ci/list-change
  xcrun swiftc -parse-as-library hosts/mac/Speakers.swift hosts/mac/DefaultInput.swift hosts/mac/Microphone.swift hosts/mac/SpeakerTests.swift -o target/ci/speakers
  target/ci/speakers
  xcrun swiftc -parse-as-library -import-objc-header hosts/mac/host.h hosts/mac/Screen.swift hosts/mac/ScreenTests.swift target/release/Virtual.o -o target/ci/screen
  target/ci/screen
  xcrun swiftc -parse-as-library -import-objc-header core/engine/Video.h core/engine/Video.swift hosts/mac/Ahead.swift hosts/mac/AheadTests.swift -o target/ci/ahead
  target/ci/ahead
  xcrun swiftc -O -parse-as-library hosts/mac/Ahead.swift hosts/mac/AheadClosingTest.swift -o target/ci/ahead-closing
  target/ci/ahead-closing 10000
  xcrun swiftc -import-objc-header core/live/include/Live.h clients/apple/Viewport.swift clients/apple/Gestures.swift clients/apple/GestureTests.swift target/release/liblaminar_live.a -framework AppKit -o target/ci/gestures
  target/ci/gestures
  xcrun swiftc -parse-as-library clients/apple/Layout.swift clients/apple/LayoutTests.swift -o target/ci/layout
  target/ci/layout
  xcrun swiftc -parse-as-library clients/apple/RemotePad.swift clients/apple/RemotePadTests.swift -o target/ci/remote-pad
  target/ci/remote-pad
  xcrun swiftc -import-objc-header core/live/include/Live.h clients/apple/SteamPad.swift clients/apple/DualSense.swift clients/apple/SteamPadTests.swift -o target/ci/steam-pad
  target/ci/steam-pad
  xcrun swiftc -import-objc-header core/live/include/Live.h clients/apple/SteamPad.swift clients/apple/DualSense.swift clients/apple/SteamMenu.swift clients/apple/SteamMenuTests.swift -o target/ci/steam-menu
  target/ci/steam-menu
fi
if part simulator; then
  SIM_ONLY=1 FIXTURE=1 bash clients/apple/ios.sh
  cargo build --locked --release -p laminar-live
  xcrun clang -Icore/live/include -c clients/apple/GestureRecorder.c -o target/ci/recorder.o
  xcrun swiftc target/ci/recorder.o target/release/liblaminar_live.a -o target/ci/recorder
  if [[ -n $recheck ]]; then
    echo "Comparing existing gesture recordings without installing or launching a simulator app"
    python3 clients/apple/check_gestures.py target/ci
  else
    python3 clients/apple/check_gestures.py target/ci --run
  fi
fi
