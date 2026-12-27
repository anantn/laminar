#!/bin/bash
# Sound while pictures take long to decode, recorded in memory. Opens no device and plays nothing (90 s).
# --back: only how the extra delay goes away again (110 s).
# --film ADDRESS CODE: with a film from sound-film.sh on another computer (2 min).
set -euo pipefail
lib=${LIVE_LIB:-target/aarch64-apple-darwin/release/liblaminar_live.a}
export MACOSX_DEPLOYMENT_TARGET=26.0
[[ -f $lib ]] || cargo build --lib --release -p laminar-live --target aarch64-apple-darwin
mkdir -p target/swift-cache
xcrun swiftc -O -D AUDIO_TEST -parse-as-library -module-cache-path target/swift-cache -target arm64-apple-macos26.0 \
  -import-objc-header core/live/include/Live.h core/apple/Look.swift core/apple/FlowShape.swift core/apple/Say.swift \
  clients/apple/ClientAudio.swift clients/apple/SoundGapTests.swift "$lib" -o target/sound-gap-tests
target/sound-gap-tests "$@"
