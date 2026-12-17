#!/bin/bash
# Everything hosts/mac/screen-trial.sh needs. Shows nothing and starts nothing.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target/ci
FIXTURE=1 EMULATE=0 bash hosts/mac/bundle.sh
echo 0 > target/emulation/mode
xcrun swiftc -parse-as-library hosts/mac/ScreenProbe.swift -o target/ci/screen-probe
test=$(cargo test --release -p laminar-live --lib --no-run --message-format=json | python3 -c '
import json, sys
print([m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")][-1])')
rm -f target/ci/screen-view  # macOS kills a signed program that was overwritten in place
cp "$test" target/ci/screen-view
