#!/bin/bash
# Dictation, alone and with microphone forwarding, end to end with a stand-in recognizer. No microphone or OS permission (about 20 s).
set -euo pipefail
export MACOSX_DEPLOYMENT_TARGET=26.0
lib=${LIVE_LIB:-target/aarch64-apple-darwin/release/liblaminar_live.a}
[[ -f $lib ]] || cargo build --lib --release -p laminar-live --target aarch64-apple-darwin
mkdir -p target/swift-cache
xcrun swiftc -O -D AUDIO_TEST -parse-as-library -module-cache-path target/swift-cache -target arm64-apple-macos26.0 \
  -import-objc-header core/live/include/Live.h core/apple/Look.swift core/apple/Say.swift core/apple/FlowShape.swift \
  clients/apple/ClientAudio.swift clients/apple/Dictation.swift clients/apple/DictationTests.swift "$lib" -o target/dictation-tests
target/dictation-tests
