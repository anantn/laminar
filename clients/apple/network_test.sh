#!/bin/bash
# Moving to another network (Wi-Fi to mobile): the old session can't come
# back, so the app dials again from 3 s of silence instead of 15. The
# simulator shares the Mac's network, so the move is told to the app
# (--moved-after) and the silence is the drawn loopback host paused for
# 6 s. Without the move the app waits it out on the same session. No
# window. Needs the EMULATE=0 simulator build; SKIP_BUILD=1 reuses it.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')}
id=in.kix.laminar.net5 out=${OUT:-out/network}
[[ -n ${OUT:-} ]] || rm -rf "$out" # never a folder that somebody else named
mkdir -p "$out"
[[ ${SKIP_BUILD:-0} == 1 ]] || EMULATE=0 bash clients/apple/emulation/build.sh
program=$(cargo test --release -p laminar-live --lib --no-run --message-format=json 2>/dev/null | python3 -c 'import json,sys
for l in sys.stdin:
    m=json.loads(l)
    if m.get("reason")=="compiler-artifact" and m.get("executable") and m["target"]["name"]=="laminar_live" and m["profile"]["test"]: print(m["executable"])' | tail -1)
xcrun simctl boot "$sim" 2>/dev/null || true; xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
now() { python3 -c 'import time; print(int(time.time()*1000))'; }
run() { # name, app args...
  local name=$1; shift
  DRAWN_HOST=127.0.0.1:52417 DRAWN_SECONDS=60 "$program" --ignored --exact nat::conform::drawn_host --nocapture >"$out/$name-host.log" 2>&1 &
  local host=$!
  sleep 2
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  xcrun simctl launch --stderr="$PWD/$out/$name.log" "$sim" "$id" --connect 127.0.0.1:52417 --forget --code 12345678 "$@" >/dev/null
  sleep 8
  local paused; paused=$(now)
  kill -STOP $host; sleep 6; kill -CONT $host
  sleep 6
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  kill $host 2>/dev/null || true; wait $host 2>/dev/null || true
  # Lines can follow output without a newline: match anywhere.
  local redial; redial=$(grep -ao 'redial,[0-9]*' "$out/$name.log" | head -1 | cut -d, -f2 || true)
  echo "$name: sessions $(grep -c 'DRAWN connected' "$out/$name-host.log"), dialled again $([[ -n $redial ]] && echo "$((redial - paused)) ms after the pause" || echo never)"
}
run moved --moved-after 4
run stayed
m=$(grep -c 'DRAWN connected' "$out/moved-host.log"); s=$(grep -c 'DRAWN connected' "$out/stayed-host.log")
[[ $m == 2 && $s == 1 ]] && echo "network test passed" || { echo "network test FAILED"; exit 1; }
