#!/bin/bash
# Drops files on the whole Linux viewer, with its host on a second private
# display, and checks that they are pasted there, whole and once, after a click
# where they fell. Touches no other display and no other clipboard. Needs Xvfb,
# xclip and an NVIDIA or VA-API encoder. About 30 s.
#   clipboard-drop.sh HOST VIEWER PATTERN
set -euo pipefail
host=$(realpath "$1") viewer=$(realpath "$2") pattern=$(realpath "$3") drop=$(realpath "$(dirname "$0")/drop.py")
work=$(mktemp -d "${TMPDIR:-/var/tmp}/drop.XXXXXX")
unset WAYLAND_DISPLAY XAUTHORITY DISPLAY
export HOME=$work XDG_RUNTIME_DIR=$work XDG_CACHE_HOME=$work/cache XDG_DATA_HOME=$work/data
export PULSE_SERVER="unix:$work/none" LIBGL_ALWAYS_SOFTWARE=1
mkdir -m 700 "$work/.laminar"
pids=()
trap 'kill "${pids[@]}" 2>/dev/null; sleep .5; kill -9 "${pids[@]}" 2>/dev/null || true; rm -rf "$work"' EXIT
display() {
  exec {n}<>"$work/$1"
  Xvfb -displayfd "$n" -screen 0 "$2" -nolisten tcp 2>/dev/null &
  pids+=($!)
  for _ in {1..50}; do [[ -s $work/$1 ]] && break; sleep .1; done
}
display there 1920x1080x24
display here 1280x800x24
there=:$(cat "$work/there") here=:$(cat "$work/here") at=127.0.0.1:49879
DISPLAY=$there "$pattern" >/dev/null 2>&1 & pids+=($!)
"$host" "$there" $at --pair --pair-auto --no-audio >"$work/host.log" 2>&1 & pids+=($!)
for _ in {1..50}; do grep -q '^Pair ' "$work/host.log" && break; sleep .1; done
code=$(sed -n 's/^Pair \([0-9]*\).*/\1/p' "$work/host.log" | head -1)
LD_LIBRARY_PATH=$(dirname "$viewer")/lib DISPLAY=$here SDL_VIDEO_DRIVER=x11 \
  "$viewer" --computer=$at "--code=$code" >"$work/viewer.log" 2>&1 & pids+=($!)
sleep 6
mkdir -p "$work/from/an album ✓/inside" "$work/from/empty"
head -c 60000000 /dev/urandom >"$work/from/an album ✓/inside/large.bin"
echo small >"$work/from/note one.txt"
echo "copied, not dropped" | DISPLAY=$here xclip -selection clipboard -i
sleep 1
try() {
  local name=$1 at=$2; shift 2
  echo "== $name, at $at"
  (cd "$work/from" && python3 "$drop" "$here" "$there" "$work/$name" "$at" "$@") ||
    { echo "FAIL: $name"; tail -n 5 "$work"/*.log; exit 1; }
}
try one 300,250 "note one.txt"
cmp "$work/from/note one.txt" "$work/one/note one.txt"
try many 900,500 "an album ✓" empty "note one.txt"
diff -r "$work/from" "$work/many"
# A window of another shape than the host's own screen has bars above and below,
# and no files go from there. Nor while the mouse is captured.
kill "${pids[-1]}"; sleep 1
LD_LIBRARY_PATH=$(dirname "$viewer")/lib DISPLAY=$here SDL_VIDEO_DRIVER=x11 \
  "$viewer" --computer=$at --host-screen=1 --windowed >"$work/viewer.log" 2>&1 & pids+=($!)
sleep 5
window=$(DISPLAY=$here xdotool search --onlyvisible --name . | tail -1)
DISPLAY=$here xdotool windowmove "$window" 0 0 windowsize "$window" 1000 800
sleep 3
[[ -z ${SHOTS:-} ]] || shot() { DISPLAY=$here import -window root "$SHOTS/$1.png"; }
NOTHING=1 try bar 500,30 "note one.txt"
[[ -z ${SHOTS:-} ]] || shot bar
try picture 500,400 "note one.txt"
cmp "$work/from/note one.txt" "$work/picture/note one.txt"
# Ctrl twice, then R, captures the mouse and frees it again, or files could never be dropped after a game.
DISPLAY=$here xdotool windowfocus --sync "$window" key --delay 60 ctrl ctrl r
sleep 1
NOTHING=1 try captured 500,400 "note one.txt"
[[ -z ${SHOTS:-} ]] || shot captured
DISPLAY=$here xdotool key --delay 60 ctrl ctrl r
sleep 1
try free 500,400 "note one.txt"
cmp "$work/from/note one.txt" "$work/free/note one.txt"
[[ $(find "$work/cache" -name '.laminar-*' -type d | wc -l) == 0 ]] || { echo "FAIL: a hidden folder is left"; exit 1; }
echo "PASS: whole, once and after the click, and nothing from beside the picture or with the mouse captured"
