#!/bin/bash
# Replay the captured input of one live trial. Run from the repository root.
set -eu
dir=${1:?trial directory}
profile=${dir##*/}
seed=1
if [[ -f $dir/replay ]]; then read -r profile seed <"$dir/replay"; fi
target/release/laminar-harness run --engine laminar --profile "$profile" --seed "$seed" --no-video \
    --source "trace:$dir/trace" --settle-ms 0 --out "$dir/${OUTPUT:-harness}"
