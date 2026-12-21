#!/bin/bash
# Voice end to end into the installed Laminar Mic (macOS, about 12 s), then
# again with the device lost mid-tone, as when the audio daemon restarts, and
# once more with a recorder that starts and stops while the viewer speaks.
# It plays nothing aloud and records only from that device.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/swift-cache
xcrun swiftc -O -D AUDIO_TEST -parse-as-library -module-cache-path target/swift-cache -import-objc-header core/live/include/Live.h -framework AppKit \
  hosts/mac/Microphone.swift tests/conform/mic.swift target/release/liblaminar_live.a -o target/mic-test
target/mic-test
target/mic-test --loss
target/mic-test --use
