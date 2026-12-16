#!/bin/bash
# The Mac host's sound on a busy computer (about 1 min). Needs no permission:
# the tone is generated and goes straight into the host's own sound buffer.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/swift-cache
cat hosts/mac/HostAudio.swift tests/conform/sound.swift >target/sound-busy.swift
xcrun swiftc -O -parse-as-library -module-cache-path target/swift-cache -import-objc-header core/live/include/Live.h \
  hosts/mac/Microphone.swift target/sound-busy.swift ${LIVE_LIB:-target/release/liblaminar_live.a} -o target/sound-busy
failed=0
for pictures in "0 0" "16 94" "45 0" "45 150"; do target/sound-busy $pictures || failed=1; done
exit $failed
