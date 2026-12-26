#!/bin/bash
# The computer's own screen after a viewer of another size, on a private X server with one
# and with two monitors: its mode and rate have to be as before, also when the host is
# told to end while it waits for a viewer to come back. And a host that only shows leaves the keys
# of the person at the computer alone. Loopback only, about six minutes.
#   linux-screen-back.sh HOST TESTS   (the host, and laminar-live's test program for screen_viewer)
# Needs Xorg with its dummy driver, xrandr, cvt, xdotool and python3-xlib, such as in a container of debian:13.
set -uo pipefail
host=$(realpath "$1") view=$(realpath "$2") work=$(mktemp -d) pids=() failed=0
export HOME=$work XDG_RUNTIME_DIR=$work LAMINAR_NO_HARDWARE=1 LAMINAR_TRIAL=1 DISPLAY=:97
trap 'kill "${pids[@]}" 2>/dev/null; wait; rm -rf "$work"' EXIT
cd "$work"
# An xrandr that refuses the rate of 75 while there is a file `refuse`, and gives no answer once if there is a file `mute`.
mkdir bin; printf '#!/bin/sh\n[ -e "%s/refuse" ] && case "$*" in *75*) exit 1;; esac\n[ "$*" = --current ] && rm "%s/mute" 2>/dev/null && exit 1\nexec %s "$@"\n' "$work" "$work" "$(command -v xrandr)" >bin/xrandr; chmod +x bin/xrandr; PATH=$work/bin:$PATH
cat >xorg.conf <<'T'
Section "Device"
  Identifier "D"
  Driver "dummy"
  VideoRam 256000
EndSection
Section "Monitor"
  Identifier "M"
  HorizSync 5-1000
  VertRefresh 5-500
EndSection
Section "Screen"
  Identifier "S"
  Device "D"
  Monitor "M"
  DefaultDepth 24
EndSection
T
Xorg :97 -config "$work/xorg.conf" -logfile "$work/x.log" -noreset -nolisten tcp 2>xorg.log & pids+=($!)
for _ in {1..100}; do xrandr >/dev/null 2>&1 && break; sleep .1; done
wide=1600 high=900
# Every monitor that shows something, with its place, size and rate.
shown() { xrandr --current | awk '/connected/ {o = $1; p = $0; sub(/^[^0-9]*[0-9]+ /, "", p); match($0, /[0-9]+x[0-9]+[+][0-9]+[+][0-9]+/); p = substr($0, RSTART, RLENGTH)} /\*/ {for (i = 2; i <= NF; ++i) if ($i ~ /\*/) {r = $i; gsub(/[^0-9.]/, "", r); print o, p, r " Hz"}}' | sort -u | paste -sd, -; }
same() { if [ "$2" = "$3" ]; then echo "ok: $1: $2"; else echo "WRONG: $1: $2 instead of $3"; failed=1; fi; }
start() { "$host" :97 127.0.0.1:49976 --pair --pair-auto --no-audio "$@" >host.log 2>&1 & h=$!; pids+=($h); for _ in {1..100}; do grep -aq 'listening on' host.log && break; sleep .1; done; sleep 1; }
# A viewer of that size with a screen of its own for SECONDS, or until it is killed. With 1 after it, it takes the computer's screen as it is.
look() {
  code=$(grep -aoE '^Pair [0-9]+' host.log | tail -1 | cut -d' ' -f2)
  SCREEN_VIEW="127.0.0.1:49976 ${code:--} $work/saved $wide $high 1 60 $1 ${2:-0}" "$view" --ignored --exact nat::conform::screen_viewer --nocapture >view.log 2>&1 & v=$!; pids+=($v)
  for _ in {1..200}; do grep -aq 'TRIAL connected' view.log && break; sleep .1; done
  grep -a 'TRIAL connected' view.log || { failed=1; tail -5 view.log host.log | sed '/Pair /d'; }
  sleep 3
}
stop() { kill $h; for _ in {1..100}; do kill -0 $h 2>/dev/null || return; sleep .1; done; echo "WRONG: the host doesn't end"; failed=1; kill -9 $h; }

held() { python3 -c '
from Xlib import X, display
held = display.Display().screen().root.query_pointer().mask & X.ShiftMask
print("ok: Shift is held" if held else "WRONG: Shift was let go")
raise SystemExit(not held)'; }

xrandr --output DUMMY0 --mode 1280x1024 --rate 75
one="DUMMY0 1280x1024+0+0 75.02 Hz" small="DUMMY0 1600x900+0+0 59.95 Hz"
same "set up" "$(shown)" "$one"
echo "0. The port is taken"
python3 -c 'import socket, time
s = socket.create_server(("127.0.0.1", 49976)); time.sleep(4)' & pids+=($!); sleep .5
"$host" :97 127.0.0.1:49976 --no-audio >host.log 2>&1 & h=$!; pids+=($h); sleep 2
grep -aq "listening on" host.log && { echo "WRONG: it says that it listens"; failed=1; }
sleep 4; grep -aq "listening on" host.log && echo "ok: it says so once the port is free" || { echo "WRONG: it doesn't listen later"; failed=1; }
stop
echo "1. One monitor, a viewer that leaves for good"
start; look 5; same "while it looks" "$(shown)" "$small"; wait $v; sleep 33; same "after it" "$(shown)" "$one"
echo "2. One monitor, a session that a change of size ended, and the host is told to end while it waits for the viewer"
xrandr --output DUMMY0 --mode 1280x1024 --rate 75; sleep 1
look 60; xrandr --output DUMMY0 --mode 1024x768 --rate 60; wait $v; sleep 1
same "while it waits" "$(shown)" "DUMMY0 1024x768+0+0 60.00 Hz"; stop; same "after it" "$(shown)" "$one"
start; look 60; kill -9 $v; sleep 5; same "5 s after a viewer was lost" "$(shown)" "$small"; stop; same "after it" "$(shown)" "$one"
echo "3. Two viewers in a row, the second with a screen as large as the computer's own"
start; look 60; kill -9 $v; wide=1280 high=1024; look 5; same "while it looks" "$(shown)" "DUMMY0 1280x1024+0+0 85.02 Hz"; wait $v; sleep 5; same "after it" "$(shown)" "$one"; stop
wide=1600 high=900
echo "4. Two monitors"
xrandr --output DUMMY0 --mode 1280x1024 --rate 75 2>/dev/null; xrandr --addmode DUMMY1 1920x1080; xrandr --output DUMMY1 --mode 1920x1080 --right-of DUMMY0
two="$one,DUMMY1 1920x1080+1280+0 59.96 Hz"; same "set up" "$(shown)" "$two"; rm -f "$work"/.laminar/*.screen
before=$(xrandr --listactivemonitors)
start; look 5; same "Extended" "$(shown)" "$two"
same "on the right" "$(xrandr --listactivemonitors | awk '/[*]Laminar /{print $3}')" "1600/423x900/238+3200+0"
wait $v; sleep 1
same "after Disconnect" "$(xrandr --listactivemonitors)" "$before"
same "both rates" "$(shown)" "$two"
wide=902 high=1310
look 60 2; same "Exclusive" "$(shown)" ""
same "alone" "$(xrandr --listactivemonitors | awk '/[*]Laminar /{print $3}')" "902/238x1310/346+0+0"
kill -9 "$h"; wait "$h" 2>/dev/null; sleep 1
same "after SIGKILL" "$(xrandr --listactivemonitors)" "$before"
same "both rates" "$(shown)" "$two"
kill "$v" 2>/dev/null || :
wide=1600 high=900
echo "5. A host that only shows, and a key held at the computer"
xrandr --output DUMMY1 --off; sleep 1
start --view-only; xdotool keydown Shift_L; held; look 5
held || failed=1
stop
echo "6. The note for the way back can't be written"
xrandr --output DUMMY0 --mode 1280x1024 --rate 75; sleep 1
for f in "$work"/.laminar/*; do case $f in *.screen* | *.lock) ;; *) mkdir -p "$f.screen.new" ;; esac; done
start; look 5; same "while it looks" "$(shown)" "$one"; wait $v
look 5 1; wait $v # the host ends such a session, and every viewer dials again like this
grep -aq 'TRIAL first picture' view.log && echo "ok: the viewer sees it" || { echo "WRONG: the viewer sees nothing"; failed=1; }
grep -aq "Can't write" host.log && echo "ok: it says why" || { echo "WRONG: it doesn't say why"; failed=1; }
stop
echo "7. The screen refuses its own rate once, and somebody sets another size after that"
rm -rf "$work"/.laminar/*.screen*; xrandr --output DUMMY0 --mode 1280x1024 --rate 75; sleep 1
touch refuse; start; look 5; wait $v; sleep 33; same "refused" "$(shown)" "DUMMY0 1280x1024+0+0 85.02 Hz"
rm refuse; look 5; wait $v; sleep 33; same "after the next viewer" "$(shown)" "$one"
touch refuse; look 5; wait $v; sleep 33; stop; rm refuse; start; same "refused, and then the host started again" "$(shown)" "$one"
touch refuse; look 5; wait $v; sleep 33; stop; rm refuse; touch mute; start; same "refused, and at the next start xrandr gives no answer once" "$(shown)" "$one"
[ -e mute ] && { echo "WRONG: nobody asked"; failed=1; }
touch refuse; look 5; wait $v; sleep 33; rm refuse; xrandr --output DUMMY0 --mode 1024x768 --rate 60
look 5; wait $v; sleep 33; same "set by hand meanwhile" "$(shown)" "DUMMY0 1024x768+0+0 60.00 Hz"; stop
[ $failed = 0 ] || sed '/^Pair /d' host.log
exit $failed
