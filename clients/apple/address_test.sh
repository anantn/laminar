#!/bin/bash
# A computer keeps the address it was paired on, and a connect falls back
# through its addresses: (1) pair with the real host, (2) an impostor on the
# announced address, then the real one, (3) a dead announced address, then
# the real one. Typing must reach only the real host. Drawn loopback hosts,
# no window. Needs the EMULATE=0 simulator build; SKIP_BUILD=1 reuses it.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')}
id=in.kix.laminar.net5
real=127.0.0.1:52417 fake=127.0.0.1:52418 dead=127.0.0.1:52499
out=${OUT:-out/address}
[[ -n ${OUT:-} ]] || rm -rf "$out" # never a folder that somebody else named
mkdir -p "$out"
[[ ${SKIP_BUILD:-0} == 1 ]] || EMULATE=0 bash clients/apple/emulation/build.sh
program=$(cargo test --release -p laminar-live --lib --no-run --message-format=json 2>/dev/null \
  | python3 -c 'import json,sys
for l in sys.stdin:
    m=json.loads(l)
    if m.get("reason")=="compiler-artifact" and m.get("executable") and m["target"]["name"]=="laminar_live" and m["profile"]["test"]: print(m["executable"])' | tail -1)
DRAWN_HOST=$real DRAWN_SECONDS=120 timeout 140 "$program" --ignored --exact nat::conform::drawn_host --nocapture >"$out/real.log" 2>&1 &
a=$!
DRAWN_HOST=$fake DRAWN_SECONDS=120 timeout 140 "$program" --ignored --exact nat::conform::drawn_host --nocapture >"$out/fake.log" 2>&1 &
b=$!
trap 'kill $a $b 2>/dev/null || true' EXIT
sleep 3
xcrun simctl boot "$sim" 2>/dev/null || true
xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
run() { # name, args...
  local name=$1; shift
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  xcrun simctl launch --stderr="$PWD/$out/$name.log" "$sim" "$id" "$@" --burst-test --panel-keyboard-test >/dev/null
  sleep 16
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
}
count() { grep -c 'DRAWN input.*kind: 4' "$1" || true; }
run pair --connect $real --forget --code 12345678
r1=$(count "$out/real.log")
run dead --connect $real --announced $dead
r3=$(count "$out/real.log"); f3=$(count "$out/fake.log")
run impostor --connect $real --announced $fake
r2=$(count "$out/real.log"); f2=$(count "$out/fake.log")
echo "paired: real got $r1; dead first: real $((r3 - r1)); impostor first: real $((r2 - r3)), impostor $f2"
# A refused address is dialled for 5 s (core keeps trying a restarting
# host), so the first burst, typed 4 s after launch, comes before the
# fallback connects; the second must arrive.
grep -h '^address,' "$out"/*.log
[[ $r1 == 23 && $((r3 - r1)) -ge 12 && $((r2 - r3)) == 23 && $f2 == 0 ]] && echo "address test passed" || { echo "address test FAILED"; exit 1; }
