#!/bin/bash
set -euo pipefail
out=$PWD/target/emulation
export FIXTURE=1 EMULATE=${EMULATE:-1}
platform=ios
if [[ ${SCENARIO:-} == tvos ]]; then platform=tvos; fi
SIM_ONLY=1 IOS_OUT="$out" bash clients/apple/apple.sh "$platform"
cargo build --release -p laminar-harness --example relay
bash hosts/mac/bundle.sh
echo "$EMULATE" >"$out/mode"
