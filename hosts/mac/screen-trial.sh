#!/bin/bash
# Try the viewer-sized desktop on this Mac's real screen. The picture changes
# size several times, every window moves and comes back, and the screen is black
# a few times, for about 5 minutes.
# Only when nobody is using the Mac, and never without the owner's yes:
#   hosts/mac/screen-trial.sh --screen-is-free
# To put everything back at any time:
#   "$HOME/Applications/Laminar Trial.app/Contents/MacOS/laminar-host" --restore-screen
# It watches no pictures and saves none. Results go to out/screen-trial.
set -uo pipefail
cd "$(dirname "$0")/../.."
[[ ${1:-} == --screen-is-free ]] || { sed -n '2,8p' "$0"; exit 2; }
app="$HOME/Applications/Laminar Trial.app"
exe="$app/Contents/MacOS/laminar-host"
address=127.0.0.1:49785
view=target/ci/screen-view
probe=target/ci/screen-probe
[[ -x $view && -x $probe && -d target/emulation/Trial.app ]] || { echo "Run hosts/mac/screen-trial-build.sh first." >&2; exit 1; }
live=$(pgrep -f '^/Users/[^/]*/Applications/Laminar Host.app/Contents/MacOS/laminar-host --desktop' | head -1)
if [[ -n $live ]] && lsof -nP -a -p "$live" -iUDP 2>/dev/null | grep UDP | grep -qv '127.0.0.1:'; then echo "A viewer is connected to this Mac. Stopping." >&2; exit 1; fi
if pgrep -f "^$app/Contents/MacOS/" >/dev/null; then echo "A trial is already running." >&2; exit 1; fi
rsync -a --delete target/emulation/Trial.app/ "$app/"
codesign --verify --strict "$app" || exit 1
out=out/screen-trial/$(date +%Y%m%d-%H%M%S)
mkdir -p "$out"
out=$(cd "$out" && pwd)
mkfifo -m 600 "$out/code"
failed=0
host_pid=
probe_pid=
say(){ echo "$(date +%T) $*" | tee -a "$out/steps.txt"; }
# Titles change on their own, so only places count.
state(){
  rm -f "$out/state.json"  # open appends
  open -W -n "$app" --stdout "$out/state.json" --stderr "$out/state.err" --args --screen-state
  grep -v '"title"' "$out/state.json" > "$out/$1.json"
}
# How many real displays are black, right now.
dark(){
  "$exe" --screen-state > "$out/$2.json" 2>/dev/null
  if grep -qx "black $1" "$out/$2.json"; then say "ok: $1 black displays $3"; else
    say "FAILED: $(grep '^black' "$out/$2.json") instead of $1 $3"
    failed=$((failed + 1))
    finish
  fi
}
restore(){ "$exe" --restore-screen 2>&1 | tee -a "$out/steps.txt"; }
finish(){
  trap - EXIT INT TERM
  [[ -n $host_pid ]] && kill "$host_pid" 2>/dev/null
  restore
  [[ -n $probe_pid ]] && kill "$probe_pid" 2>/dev/null
  rm -f "$out/code" "$out/saved"
  say "done, $failed failed. Results in $out"
  exit $((failed > 0))
}
trap finish EXIT INT TERM
same(){
  state "$1"
  if cmp -s "$out/before.json" "$out/$1.json"; then say "ok: everything is back after $1"; else
    say "FAILED: not everything is back after $1 (diff $out/before.json $out/$1.json)"
    failed=$((failed + 1))
    finish
  fi
}
start(){
  rm -f "$out/saved"
  open -n "$app" --env LAMINAR_TRIAL=screen --stdout "$out/$1-host.out" --stderr "$out/$1-host.err" --args --desktop virtual --view-only --pair-auto \
    --bind $address --trial-pipe "$out/code" --report-dir "$out"
  code=$(timeout 15 cat "$out/code") || { say "FAILED: no host"; failed=1; finish; }
  host_pid=$(pgrep -f "^$exe --desktop virtual .*$out" | head -1)
}
# name width height scale hz seconds own
session(){
  LAMINAR_TRIAL=screen SCREEN_VIEW="$address $code $out/saved $2 $3 $4 $5 $6 ${7:-0}" timeout 60 "$view" --ignored --exact nat::conform::screen_viewer \
    --nocapture > "$out/$1.txt" 2>&1
  say "$1: $(grep -a TRIAL "$out/$1.txt" | tr '\n' ';' | cut -c1-300)"
}

"$probe" > "$out/windows.txt" 2>&1 &
probe_pid=$!
sleep 4
state before
say "before: $(grep -c '"uuid"' "$out/before.json") displays, $(grep -c '"pid"' "$out/before.json") windows, $(tail -1 "$out/before.json")"

grep -q 'accessibility true' "$out/before.json" || { say "The trial app has no Accessibility permission, so windows can't be put back. Stopping."; failed=1; finish; }

# Black on its own first. This shell kills it after 3 seconds, whatever it does.
(sleep 3; pkill -9 -f "^$exe --screen-black") &
open -n "$app" --stdout "$out/black.txt" --stderr "$out/black.err" --args --screen-black
sleep 1
dark 1 short-black "while it should be"
sleep 3
dark 0 after-black "once its process was killed"
same "a short black"

start dark
session dark 1920 1080 1 60 24 2 &
sleep 9
dark 1 session-black "in a viewer-only session"
open -W -n "$app" --args --screen-key
sleep 1
dark 0 key "after the keys for the picture"
wait $! 2>/dev/null
sleep 8
same "a dark session"
session dark-helper 1920 1080 1 60 20 2 &
sleep 9
dark 1 helper-black "before the helper is killed"
pkill -9 -f "^$exe --screen-guard"
sleep 1
dark 0 helper-gone "once the helper was killed"
kill "$host_pid" 2>/dev/null
host_pid=
pkill -f 'screen-view.*screen_viewer'
sleep 6
restore
same "a killed helper in the dark"

start sizes
session phone 1206 2622 3 60 8
session unfolded 2007 2853 3 120 8
session desktop 3840 2160 2 120 8
session own-screen 1920 1080 1 60 5 1
session window 1600 1000 1 60 5
sleep 8
same "a normal end"

session before-drop 2560 1440 1 60 30 &
sleep 12
pkill -9 -f 'screen-view.*screen_viewer'
wait $! 2>/dev/null
sleep 5
session after-drop 2560 1440 1 60 5
sleep 8
same "a dropped link"

session before-crash 2560 1440 1 60 30 &
sleep 12
kill -9 "$host_pid"
host_pid=
sleep 10
pkill -f 'screen-view.*screen_viewer'
wait 2>/dev/null $! || true
same "a crashed host"

start helper
session before-helper 2560 1440 1 60 30 &
sleep 12
pkill -9 -f "^$exe --screen-guard"
sleep 3
kill "$host_pid" 2>/dev/null
host_pid=
sleep 6
restore
pkill -f 'screen-view.*screen_viewer'
same "a crashed helper"
finish
