#!/bin/bash
# Typing from the controls' keyboard reaches the host: the app must send all
# 23 characters and the test host receive them. The host is core's drawn
# loopback host (no window, no capture, nothing injected), so this runs
# while someone uses the Mac's desktop. Needs the EMULATE=0 simulator build
# (clients/apple/emulation/build.sh); SKIP_BUILD=1 reuses both builds.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')}
id=in.kix.laminar.net5
addr=127.0.0.1:52417
out=${OUT:-out/typing}
[[ -n ${OUT:-} ]] || rm -rf "$out" # never a folder that somebody else named
mkdir -p "$out"
if [[ ${SKIP_BUILD:-0} != 1 ]]; then
  EMULATE=0 bash clients/apple/emulation/build.sh
fi
cargo test --release -p laminar-live --lib --no-run --message-format=json 2>/dev/null \
  | python3 -c 'import json,sys
for l in sys.stdin:
    m=json.loads(l)
    if m.get("reason")=="compiler-artifact" and m.get("executable") and m["target"]["name"]=="laminar_live" and m["profile"]["test"]: print(m["executable"])' \
  | tail -1 >"$out/program"
program=$(cat "$out/program")
[[ -x $program ]] || { echo "No test program"; exit 1; }
DRAWN_HOST=$addr DRAWN_SECONDS=60 timeout 80 "$program" --ignored --exact nat::conform::drawn_host --nocapture >"$out/host.log" 2>&1 &
host=$!
trap 'kill $host 2>/dev/null || true' EXIT
sleep 3
xcrun simctl boot "$sim" 2>/dev/null || true
xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
xcrun simctl launch --stderr="$PWD/$out/client.log" "$sim" "$id" \
  --connect "$addr" --forget --code 12345678 --burst-test --panel-keyboard-test >/dev/null
sleep 14
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
sent=$(grep -c '^typed,4' "$out/client.log" || true)
got=$(grep -c 'DRAWN input.*kind: 4' "$out/host.log" || true)
echo "typing: app sent $sent, host received $got of 23"
[[ $sent == 23 && $got == 23 ]] && echo "typing test passed" || { echo "typing test FAILED"; exit 1; }
