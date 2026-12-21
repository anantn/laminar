#!/bin/bash
# Take over a busy host from the iPhone viewer in the simulator, the way a
# person meets it: the app leaves for the background, another device takes
# the computer, the app comes back. A busy answer must end in Take Over
# within 5 s (never core's "showing on another device" text), and Take Over must work. Then
# a fresh launch with an address (a person's own connect, like a tap in the
# list) must take the computer without an offer.
# Needs the iPhone Duo simulator; SKIP_BUILD=1 reuses the fixtures.
set -euo pipefail
cd "$(dirname "$0")/../.."
fixed="$HOME/Applications/Laminar Trial.app"
if [[ ${SKIP_BUILD:-0} != 1 ]]; then
  EMULATE=0 bash clients/apple/emulation/build.sh
  cargo build --release -p laminar-live --example hold
fi
[[ $(cat target/emulation/mode) == 0 ]] || { echo 'Rebuild the fixture with EMULATE=0' >&2; exit 1; }
if pgrep -f "^$fixed/Contents/MacOS/" >/dev/null; then echo "A trial is already running at $fixed" >&2; exit 1; fi
mkdir -p "$fixed"
rsync -a --delete target/emulation/Trial.app/ "$fixed/"
sim=$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')
[[ -n "$sim" ]] || { echo 'No matching simulator' >&2; exit 1; }
xcrun simctl bootstatus "$sim" -b
id=in.kix.laminar.net5
dir=${OUT:-out/takeover/$(date +%s)}
mkdir -p "$dir"; dir=$(cd "$dir" && pwd)
echo "Takeover test output in $dir"
addr=127.0.0.1:49785
mkfifo -m 600 "$dir/fifo"
hold=
cleanup(){
  [[ -n $hold ]] && kill "$hold" 2>/dev/null || true
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  if [[ -n ${pid:-} ]] && ps -p "$pid" -o command= | grep -Fq -- "--trial-pipe $dir/fifo"; then kill -TERM "$pid"; fi
  xcrun simctl uninstall "$sim" "$id" || true
}
trap cleanup EXIT
xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
open -n "$fixed" --stdout "$dir/host.out" --stderr "$dir/host.err" --env "LAMINAR_LOG=$dir" \
  --args --report-dir "$dir" --bind "$addr" --pair-auto --trial-pipe "$dir/fifo" --scratch --window-only
sleep 1
pid=$(pgrep -f "^$fixed/Contents/MacOS/laminar-host .*--report-dir $dir")
log="$dir/app.log"
wait_for(){ # pattern file seconds
  local end=$((SECONDS + $3))
  while ((SECONDS < end)); do grep -q "$1" "$2" 2>/dev/null && return 0; sleep .1; done
  echo "Timed out waiting for '$1' in $2" >&2; tail -20 "$2" >&2 || true; return 1
}
count(){ grep -c "$1" "$2" 2>/dev/null || true; }
wait_count(){ # pattern file n seconds
  local end=$((SECONDS + $4))
  while ((SECONDS < end)); do (($(count "$1" "$2") >= $3)) && return 0; sleep .1; done
  echo "Timed out waiting for $3 x '$1' in $2" >&2; tail -20 "$2" >&2 || true; return 1
}

# 1. The app pairs and streams, then goes to the background (Leave).
code=$(timeout 15 cat "$dir/fifo"); [[ $code =~ ^[0-9]{8}$ ]]
: >"$log"
xcrun simctl launch --stderr="$log" "$sim" "$id" --connect "$addr" --forget --code "$code" --takeover-test
wait_for 'takeover-test streaming' "$log" 20
xcrun simctl launch "$sim" com.apple.Preferences >/dev/null
sleep 2

# 2. Another device pairs and holds the computer.
target/release/examples/hold "$addr" "$dir/other.vault" 60 "$dir/fifo" >"$dir/other.log" 2>&1 &
hold=$!
wait_for '^holding' "$dir/other.log" 15

# 3. Back to the app: Take Over within 5 s, then it works.
back=$SECONDS
xcrun simctl launch "$sim" "$id" >/dev/null
wait_for 'takeover-test offered .* Take Over' "$log" 5
echo "offered after $((SECONDS - back)) s: $(grep 'takeover-test offered' "$log" | tail -1)"
wait_for 'took over' "$dir/other.log" 10
wait_count 'takeover-test streaming' "$log" 2 10
! grep -q 'showing on another device' "$log"
wait "$hold" || true; hold=

# 4. The other device takes it back; a person's own connect (a launch with
#    an address, as a tap in the list) takes over at once, with no offer.
target/release/examples/hold "$addr" "$dir/other.vault" 60 >"$dir/other2.log" 2>&1 &
hold=$!
wait_for '^holding' "$dir/other2.log" 15
xcrun simctl terminate "$sim" "$id"
: >"$dir/app2.log"
xcrun simctl launch --stderr="$dir/app2.log" "$sim" "$id" --connect "$addr" --takeover-test
wait_for 'takeover-test streaming' "$dir/app2.log" 10
wait_for 'took over' "$dir/other2.log" 10
[[ $(count 'takeover-test offered' "$dir/app2.log") == 0 ]] || { echo 'A tap was offered Take Over' >&2; exit 1; }
echo "takeover test passed"
