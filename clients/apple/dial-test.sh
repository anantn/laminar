#!/bin/bash
# A connect without an answer and the one after it: DialTests.swift. Builds target/dial-test/dial-test, 10 s to run.
# Run it in a virtual Mac (tools/macvm): it uses the keychain, which may ask on a person's own.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/dial-test target/swift-cache; export MACOSX_DEPLOYMENT_TARGET=27.0
lib=${LIVE_LIB:-target/aarch64-apple-darwin/release/liblaminar_live.a}
[[ -n ${LIVE_LIB:-} ]] || cargo build --lib --release -p laminar-live --target aarch64-apple-darwin
a=clients/apple c=core/apple
xcrun swiftc -D UI_TEST -D DIAL_TEST -D VIEWER -parse-as-library -module-cache-path target/swift-cache \
  -target arm64-apple-macos27.0 -import-objc-header core/live/include/Live.h -suppress-warnings \
  $c/{Session,Look,Say,FlowShape}.swift $a/{Computers,Pairing,Share,Guide,Client,Layout,DualSense,Surface,ClientAudio,Viewport,MacInput,Locked,Controls,OwnBar,Ring,BarIcon,History,Flight,Dictation,DialTests}.swift \
  "$lib" -o target/dial-test/dial-test
echo target/dial-test/dial-test
