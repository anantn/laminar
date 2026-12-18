#!/bin/bash
# The Apple viewer against a drawn loopback host in the simulator: a host that
# dies and starts again is found by a fresh-only dial beside the session in
# about 3 s (it was 15); Wi-Fi pauses of 5 and 10 s keep the session; a move
# to another network still dials again from 3 s; the app in the background
# and back makes one new session. Never two sessions at once. No window.
# Needs the EMULATE=0 simulator build; SKIP_BUILD=1 reuses it.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Air \(/{print $2; exit}')}
id=in.kix.laminar.net5 out=${OUT:-out/redial}
port=${PORT:-52419}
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
pairing=$PWD/$out/pairing
host() { # log
  DRAWN_PAIRING=$pairing DRAWN_HOST=127.0.0.1:$port DRAWN_SECONDS=90 "$program" --ignored --exact nat::conform::drawn_host --nocapture >>"$1" 2>&1 &
  echo $!
}
first() { grep -ao "$1,[0-9]*" "$2" | head -1 | cut -d, -f2 || true; }
fails=0
check() { # name, condition, text
  if eval "$2"; then echo "$1: $3"; else echo "$1: FAILED: $3"; fails=$((fails + 1)); fi
}
run() { # name, what, app args...
  local name=$1 what=$2; shift 2
  local log=$out/$name.log hlog=$out/$name-host.log
  local h; h=$(host "$hlog")
  sleep 2
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  local pair=(); [[ -s $pairing ]] || pair=(--forget --code 12345678)
  xcrun simctl launch --stderr="$PWD/$log" "$sim" "$id" --connect 127.0.0.1:$port ${pair[@]+"${pair[@]}"} "$@" >/dev/null
  sleep 8
  local at; at=$(now)
  case $what in
    restart) kill -9 "$h"; wait "$h" 2>/dev/null || true; sleep 0.5; h=$(host "$hlog"); sleep 12 ;;
    pause* | moved*) local s=${what#pause}; s=${s#moved}; kill -STOP "$h"; sleep "$s"; kill -CONT "$h"; sleep 8 ;;
    background)
      xcrun simctl launch "$sim" com.apple.Preferences >/dev/null; sleep 5
      xcrun simctl launch "$sim" "$id" >/dev/null 2>&1 || true; sleep 8 ;;
  esac
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  kill "$h" 2>/dev/null || true; wait "$h" 2>/dev/null || true
  local sessions; sessions=$(grep -c 'DRAWN connected' "$hlog" || true)
  local fresh switch redial
  fresh=$(first fresh "$log"); switch=$(first switch "$log"); redial=$(first redial "$log")
  local back=never; [[ -n $switch ]] && back="$((switch - at)) ms"
  echo "$name: host sessions $sessions, first fresh dial $([[ -n $fresh ]] && echo "$((fresh - at)) ms" || echo never), switched $back, redial $([[ -n $redial ]] && echo "$((redial - at)) ms" || echo never)"
  case $what in
    restart) check "$name" '[[ $sessions == 2 && -n $switch && $((switch - at)) -lt 5000 ]]' "back within 5 s, one new session" ;;
    pause*) check "$name" '[[ $sessions == 1 && -z $switch ]]' "the same session carries on" ;;
    moved*) check "$name" '[[ $sessions == 2 ]]' "one new session after the move" ;;
    background) check "$name" '[[ $sessions == 2 && -z $switch ]]' "one new session on coming back" ;;
  esac
  # Every session's end is seen by the host before the next one starts.
  python3 - "$hlog" <<'PY' || { echo "$name: FAILED: two sessions at once"; fails=$((fails + 1)); }
import sys
open_ = 0
for line in open(sys.argv[1], errors="replace"):
    if "DRAWN listening" in line: open_ = 0  # a host started (again)
    if "DRAWN connected" in line:
        open_ += 1
        if open_ > 1: sys.exit(1)
    if "DRAWN session ended" in line: open_ -= 1
PY
}
run restart restart
run pause5 pause5
run pause10 pause10
run moved moved6 --moved-after 4
run background background
xcrun simctl shutdown "$sim" 2>/dev/null || true
[[ $fails == 0 ]] && echo "redial test passed" || { echo "redial test FAILED ($fails)"; exit 1; }
