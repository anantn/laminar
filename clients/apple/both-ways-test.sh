#!/bin/bash
# Sound from the computer while an app there uses this microphone, with known sound in both
# directions. About 80 s, or minutes for its longest part as an argument. --phone: as on an
# iPhone, whose microphone opens once more when sound begins. Opens no device, plays nothing.
set -euo pipefail
lib=${LIVE_LIB:-target/aarch64-apple-darwin/release/liblaminar_live.a}
export MACOSX_DEPLOYMENT_TARGET=26.0
[[ -f $lib ]] || cargo build --lib --release -p laminar-live --target aarch64-apple-darwin
mkdir -p target/swift-cache
xcrun swiftc -O -D AUDIO_TEST -parse-as-library -module-cache-path target/swift-cache -target arm64-apple-macos26.0 \
  -import-objc-header core/live/include/Live.h core/apple/Look.swift core/apple/FlowShape.swift core/apple/Say.swift \
  clients/apple/ClientAudio.swift clients/apple/BothWaysTests.swift "$lib" -o target/both-ways-tests
target/both-ways-tests "$@"
