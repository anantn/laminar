#!/bin/bash
set -eu
# Without a version the compilers take this Mac's own, and the host starts on no older one.
export MACOSX_DEPLOYMENT_TARGET=26.0
target=arm64-apple-macos$MACOSX_DEPLOYMENT_TARGET
libs=()
files=(core/apple/Session.swift hosts/mac/ListChange.swift hosts/mac/Host.swift hosts/mac/HostAudio.swift hosts/mac/Microphone.swift hosts/mac/Speakers.swift hosts/mac/DefaultInput.swift hosts/mac/Screen.swift hosts/mac/Apps.swift hosts/mac/Monitors.swift hosts/mac/Desktop.swift hosts/mac/KeyFilter.swift hosts/mac/Ahead.swift core/apple/Look.swift core/apple/Say.swift core/apple/FlowShape.swift hosts/mac/HostMenu.swift hosts/mac/ShareEngine.swift)
# clients/apple/check.sh only asks whether the Swift files compile.
if [[ ${CHECK:-} == 1 ]]; then
  if [[ ${FIXTURE:-} == 1 ]]; then files+=(-D FIXTURE -D EMULATE clients/apple/emulation/{Fixtures,Source,Busy}.swift hosts/mac/Comparison.swift); fi
  exec xcrun swiftc -target "$target" -wmo -typecheck -parse-as-library -module-cache-path target/swift-cache -import-objc-header hosts/mac/host.h "${files[@]}"
fi
cargo build --locked --release -p laminar-live
xcrun clang -target "$target" -fobjc-arc -c hosts/mac/Virtual.m -o target/release/Virtual.o
# The bundle below copies from target/release, whatever OUT a caller exported.
OUT=target/release bash core/audio/hal/build.sh
if [[ ${FIXTURE:-} == 1 ]]; then libs+=(-D FIXTURE clients/apple/emulation/Fixtures.swift hosts/mac/Comparison.swift); fi
if [[ ${EMULATE:-} == 1 ]]; then libs+=(-D EMULATE clients/apple/emulation/Source.swift clients/apple/emulation/Busy.swift); fi
xcrun swiftc -target "$target" -O -parse-as-library -module-cache-path target/swift-cache -import-objc-header hosts/mac/host.h "${files[@]}" target/release/Virtual.o target/release/liblaminar_live.a ${libs[@]+"${libs[@]}"} -o target/release/laminar-host
if [[ -n ${IDENTITY:-} ]]; then codesign -f -s "$IDENTITY" target/release/laminar-host; fi
