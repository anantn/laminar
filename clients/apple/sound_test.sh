#!/bin/bash
# Sound reaches the speaker: core's drawn loopback host sends a 400 Hz tone that
# nobody hears (a thousandth of full loudness), and the app writes how loud its
# last mixer is. For systems with an older sound call than ours (iOS and tvOS 26).
# Needs the EMULATE=0 simulator build; SKIP_BUILD=1 reuses both builds. TV=1 for Apple TV.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')}
id=in.kix.laminar.net5
addr=127.0.0.1:52417
out=${OUT:-out/sound}
[[ -n ${OUT:-} ]] || rm -rf "$out" # never a folder that somebody else named
mkdir -p "$out"
app=target/live/iphonesimulator/Laminar.app
if [[ ${TV:-0} == 1 ]]; then app=target/emulation/Laminar.app; fi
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
DRAWN_TONE=1 DRAWN_LOUD=0.001 DRAWN_HOST=$addr DRAWN_SECONDS=60 timeout 80 "$program" --ignored --exact nat::conform::drawn_host --nocapture >"$out/host.log" 2>&1 &
host=$!
trap 'kill $host 2>/dev/null || true' EXIT
sleep 3
xcrun simctl boot "$sim" 2>/dev/null || true
xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl install "$sim" "$app"
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
xcrun simctl launch --stderr="$PWD/$out/client.log" "$sim" "$id" \
  --connect "$addr" --forget --code 12345678 --sound-log ${VIEWER_ARGS:-} >/dev/null
sleep 14
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
# Not the first second, and only what is a tone of about that loudness.
heard=$(awk -F, '/^sound,/ && ++n > 10 && $3 > 0.0003 && $3 < 0.003' "$out/client.log" | wc -l | tr -d ' ')
all=$(grep -c '^sound,' "$out/client.log" || true)
echo "sound: the tone was in $heard of $all buffers on the way to the speaker"
(( heard > 50 )) && echo "sound test passed" || { echo "sound test FAILED"; exit 1; }
