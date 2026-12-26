#!/bin/bash
# The whole Linux host and viewer on two private displays, with a session
# between them that shows moving pictures. Copies files each way while it
# runs, checks them, compares the pictures' timing with and without, and
# kills the viewer in the middle of a copy.
# Touches no other display and no other clipboard. Needs Xvfb, xclip and an
# NVIDIA or VA-API encoder. About 80 s.
#   clipboard-app.sh HOST VIEWER PATTERN [MB]

# Also used by the hidden Wayland test, with X11 at just one end.
display() {
  exec {n}<>"$work/$1"
  Xvfb -displayfd "$n" -screen 0 "$2" -nolisten tcp 2>/dev/null &
  pids+=($!)
  for _ in {1..50}; do [[ -s $work/$1 ]] && break; sleep .1; done
}
clip() { DISPLAY=$1 timeout "$2" xclip -selection clipboard "${@:3}"; }
# Wait until Laminar offers KIND there, not what was copied there before: only
# its offers say what a clipboard history should do. Then paste it.
paste() {
  local offers
  for _ in {1..100}; do
    offers=$(clip "$1" 2 -t TARGETS -o 2>/dev/null || true)
    grep -qx "$2" <<<"$offers" && grep -qx x-kde-passwordManagerHint <<<"$offers" && break
    sleep .05
  done
  clip "$1" 120 -t "$2" -o
}
[[ ${BASH_SOURCE[0]} == "$0" ]] || return 0

set -euo pipefail
host=$(realpath "$1") viewer=$(realpath "$2") pattern=$(realpath "$3") mb=${4:-300}
work=$(mktemp -d "${TMPDIR:-/var/tmp}/clip.XXXXXX")
unset WAYLAND_DISPLAY XAUTHORITY DISPLAY
export HOME=$work XDG_RUNTIME_DIR=$work XDG_CACHE_HOME=$work/cache XDG_DATA_HOME=$work/data
export PULSE_SERVER="unix:$work/none" LIBGL_ALWAYS_SOFTWARE=1
mkdir -m 700 "$work/.laminar"
pids=()
keep() { [[ -z ${KEEP:-} ]] || { mkdir -p "$KEEP"; cp "$work"/*.log "$work"/{phases,flight} "$KEEP" || true; }; }
trap 'keep 2>/dev/null; kill "${pids[@]}" 2>/dev/null; sleep .5; kill -9 "${pids[@]}" 2>/dev/null || true; rm -rf "$work"' EXIT
display there 1920x1080x24
display here 1280x800x24
there=:$(cat "$work/there") here=:$(cat "$work/here") at=127.0.0.1:49879
# The pattern ends by itself after a minute.
(trap "kill \$!" TERM; while :; do DISPLAY=$there "$pattern" >/dev/null 2>&1 & wait $!; done) & pids+=($!)
"$host" "$there" $at --pair --pair-auto --no-audio >"$work/host.log" 2>&1 & pids+=($!)
for _ in {1..50}; do grep -q '^Pair ' "$work/host.log" && break; sleep .1; done
code=$(sed -n 's/^Pair \([0-9]*\).*/\1/p' "$work/host.log" | head -1)
LD_LIBRARY_PATH=$(dirname "$viewer")/lib DISPLAY=$here SDL_VIDEO_DRIVER=x11 \
  "$viewer" --computer=$at "--code=$code" "--flight=$work/flight" >"$work/viewer.log" 2>&1 & app=$!; pids+=($app)
now() { date +%s%N; }
# The pictures shown so far: the viewer writes one row for each.
rows() { wc -l <"$work/flight"; }
sleep 6
echo "hello from here ✓" | clip "$here" 5 -i
begun=$(now)
until [[ $(clip "$there" 2 -t UTF8_STRING -o 2>/dev/null) == "hello from here ✓" ]]; do
  (($(now) - begun < 5000000000)) || { echo "FAIL: no text"; tail -n 5 "$work"/*.log; exit 1; }
done
echo "text arrives after $((($(now) - begun) / 1000000)) ms"
mkdir -p "$work/from/album"
head -c "$((mb * 1000000))" /dev/urandom >"$work/from/album/large.bin"
echo small >"$work/from/note one.txt"
sum=$(sha256sum <"$work/from/album/large.bin")
sleep 1
from=$(rows); sleep 8
echo "without $from $(rows)" >"$work/phases"
for way in "to-the-host $here $there" "to-the-viewer $there $here"; do
  read -r name a b <<<"$way"
  printf 'file://%s\r\nfile://%s\r\n' "$work/from/album" "$work/from/note%20one.txt" | clip "$a" 5 -t text/uri-list -i
  from=$(rows); begun=$(now); got=$(paste "$b" text/uri-list | tr -d '\r'); end=$(now)
  echo "$name $from $(rows)" >>"$work/phases"
  folder=$(head -1 <<<"$got"); folder=${folder#file://}
  [[ $folder == "$work/cache/"* && $(sha256sum <"$folder/large.bin") == "$sum" ]] || { echo "FAIL: $name: $got"; tail -n 5 "$work"/*.log; exit 1; }
  echo "$name: $mb MB in $(((end - begun) / 1000000)) ms, $((mb * 8000 / ((end - begun) / 1000000))) Mb/s, whole"
  sleep 1
done
# The viewer is killed in the middle of a paste on the host. The program there
# gets an end, not a hang, and no part of a file stays.
printf 'file://%s\r\n' "$work/from/album" | clip "$here" 5 -t text/uri-list -i
sleep 1
# Files wait in a hidden folder until all are complete.
waiting() { find "$work/cache" -name '.laminar-*' -type d | wc -l; }
clip "$there" 60 -t text/uri-list -o >"$work/cut" 2>/dev/null & cut=$!
sleep 1; during=$(waiting); find "$work/cache" -name large.bin | sort >"$work/placed"
kill -9 "$app"; begun=$(now); wait $cut || true
took=$((($(now) - begun) / 1000000)); sleep 1
after=$(waiting)
[[ $during == 1 && $after == 0 && ! -s $work/cut && -z $(find "$work/cache" -name large.bin | sort | comm -13 "$work/placed" -) ]] && ((took < 45000)) ||
  { echo "FAIL: killed viewer: $during then $after folders waiting, $(wc -c <"$work/cut") bytes pasted, $took ms"; exit 1; }
echo "a killed viewer: the paste ends after $took ms, nothing left"
python3 - "$work" <<'PY'
import sys
work = sys.argv[1]
rows = [[int(float(v)) for v in l.split(',')] for l in open(f'{work}/flight') if l.count(',') == 12 and l.endswith('\n')]
for line in open(f'{work}/phases'):
    name, a, b = line.split()
    part = rows[int(a):int(b)]
    if len(part) < 20:
        print(f'{name}: only {len(part)} pictures'); continue
    # Capture to decoded, on the host's clock, and the time between pictures shown.
    late = sorted((r[5] + r[6] - r[3]) / 1e6 for r in part)
    gaps = sorted((y[11] - x[11]) / 1e6 for x, y in zip(part, part[1:]))
    at = lambda v, q: v[min(len(v) - 1, int(len(v) * q))]
    print(f'{name}: {1000 * len(gaps) / sum(gaps):.1f} pictures/s, capture to decoded '
          + '/'.join(f'{at(late, q):.1f}' for q in (.5, .95, .99)) + ' ms, gaps '
          + '/'.join(f'{at(gaps, q):.1f}' for q in (.5, .95, .99, 1)) + ' ms')
PY
