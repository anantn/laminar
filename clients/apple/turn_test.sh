#!/bin/bash
# How long the picture is gone when the Duo turns or folds: a drawn
# loopback host with a desktop of its own (so each turn reconnects at the
# new size), the app's --geometry-test, and the app's "gap,<ms>" lines:
# from closing the old session to the first picture of the new one. The
# wait before closing (0.32 s, 1.25 s half open) comes on top. No window.
# Needs the EMULATE=0 simulator build.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')} id=in.kix.laminar.net5 out=out/gap
rm -rf $out; mkdir -p $out
program=$(cargo test --release -p laminar-live --lib --no-run --message-format=json 2>/dev/null | python3 -c 'import json,sys
for l in sys.stdin:
    m=json.loads(l)
    if m.get("reason")=="compiler-artifact" and m.get("executable") and m["target"]["name"]=="laminar_live" and m["profile"]["test"]: print(m["executable"])' | tail -1)
DRAWN_MIRROR=0 DRAWN_HOST=127.0.0.1:52417 DRAWN_SECONDS=150 timeout 170 "$program" --ignored --exact nat::conform::drawn_host --nocapture >$out/host.log 2>&1 &
a=$!; trap 'kill $a 2>/dev/null || true' EXIT
sleep 3
xcrun simctl boot $sim 2>/dev/null || true; xcrun simctl bootstatus $sim -b >/dev/null
xcrun simctl install $sim target/live/iphonesimulator/Laminar.app
for run in 1 2 3; do
  xcrun simctl terminate $sim $id 2>/dev/null || true
  extra=""; [[ $run == 1 ]] && extra="--forget --code 12345678"
  xcrun simctl launch --stderr="$PWD/$out/run$run.log" $sim $id --connect 127.0.0.1:52417 $extra --geometry-test >/dev/null
  sleep 28
done
xcrun simctl terminate $sim $id 2>/dev/null || true
grep -h '^gap,' $out/run*.log | cut -d, -f2 | sort -n | awk '{a[NR]=$1} END {print NR " turns: median " a[int((NR+1)/2)] " ms, worst " a[NR] " ms"}'
