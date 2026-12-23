#!/bin/bash
# The whole Linux host and viewer on two private displays with a simulated
# link between them, and somebody who types all the time. After a while
# without, a file of 1 GB is pasted on the other side, which never gets it
# all. Prints how late keys and pictures are, with and without. About 50 s.
# Touches no other display and no other clipboard.
#   clipboard-slow.sh HOST VIEWER PATTERN RELAY PROFILE to-host|to-viewer
set -euo pipefail
host=$(realpath "$1") viewer=$(realpath "$2") pattern=$(realpath "$3") relay=$(realpath "$4")
profile=$5 way=$6 tools=$(realpath "$(dirname "$0")")
work=$(mktemp -d "${TMPDIR:-/var/tmp}/clip.XXXXXX")
unset WAYLAND_DISPLAY XAUTHORITY DISPLAY
export HOME=$work XDG_RUNTIME_DIR=$work XDG_CACHE_HOME=$work/cache XDG_DATA_HOME=$work/data
export PULSE_SERVER="unix:$work/none" LIBGL_ALWAYS_SOFTWARE=1 LAMINAR_RELAY=1
mkdir -m 700 "$work/.laminar"
pids=()
keep() { [[ -z ${KEEP:-} ]] || { mkdir -p "$KEEP"; cp "$work"/*.log "$work"/{phases,flight,keys} "$KEEP" || true; }; }
trap 'keep 2>/dev/null; kill "${pids[@]}" 2>/dev/null; sleep .5; kill -9 "${pids[@]}" 2>/dev/null || true; rm -rf "$work"' EXIT
display() {
  exec {n}<>"$work/$1"
  Xvfb -displayfd "$n" -screen 0 "$2" -nolisten tcp 2>/dev/null &
  pids+=($!)
  for _ in {1..50}; do [[ -s $work/$1 ]] && break; sleep .1; done
}
display there 1920x1080x24
display here 1280x800x24
there=:$(cat "$work/there") here=:$(cat "$work/here")
# The relay has a second set of ports, so both ways can run side by side.
if [[ $way == to-host ]]; then at=127.0.0.1:49861 option=--compare; else at=127.0.0.1:49859 option=; fi
"$relay" "$profile" 1 $option >"$work/relay.log" 2>&1 & pids+=($!)
(trap "kill \$!" TERM; while :; do DISPLAY=$there "$pattern" >/dev/null 2>&1 & wait $!; done) & pids+=($!)
"$host" "$there" $at --pair --pair-auto --no-audio >"$work/host.log" 2>&1 & pids+=($!)
for _ in {1..50}; do grep -q '^Pair ' "$work/host.log" && break; sleep .1; done
code=$(sed -n 's/^Pair \([0-9]*\).*/\1/p' "$work/host.log" | head -1)
LD_LIBRARY_PATH=$(dirname "$viewer")/lib DISPLAY=$here SDL_VIDEO_DRIVER=x11 \
  "$viewer" --computer=$at "--code=$code" "--flight=$work/flight" >"$work/viewer.log" 2>&1 & pids+=($!)
clip() { DISPLAY=$1 timeout "$2" xclip -selection clipboard "${@:3}"; }
fail() { echo "FAIL: $1"; tail -n 5 "$work"/*.log; exit 1; }
sleep 8
python3 "$tools/keys.py" "$here" "$there" >"$work/keys" 2>"$work/keys.log" & pids+=($!)
# The picture's rate settles first.
sleep 8
phase() { echo "$1 $(wc -l <"$work/flight") $(date +%s%N)" >>"$work/phases"; }
phase without; sleep 12; phase end
if [[ $way == to-host ]]; then a=$here b=$there; else a=$there b=$here; fi
truncate -s 1G "$work/large.bin"
printf 'file://%s\r\n' "$work/large.bin" | clip "$a" 5 -t text/uri-list -i
for _ in {1..100}; do clip "$b" 2 -t TARGETS -o 2>/dev/null | grep -qx text/uri-list && break; sleep .05; done
(clip "$b" 60 -t text/uri-list -o >"$work/pasted" 2>/dev/null || true) & pids+=($!)
have() { find "$work/cache" -name large.bin -printf '%s\n' 2>/dev/null | head -1; }
for _ in {1..100}; do (($(have || echo 0) > 0)) 2>/dev/null && break; sleep .1; done
from=$(have); phase "$way"; sleep 15; phase end
[[ -n $from ]] || fail "no file on its way"
echo "$way over $profile: the file at $((($(have) - from) * 8 / 15000)) kb/s"
python3 - "$work" <<'PY'
import math, sys
work = sys.argv[1]
rows = [[int(float(v)) for v in l.split(',')] for l in open(f'{work}/flight') if l.count(',') == 12 and l.endswith('\n')]
keys = [(int(a), float(b)) for a, b in (l.split() for l in open(f'{work}/keys'))]
at = lambda v, q: v[min(len(v) - 1, int(len(v) * q))]
show = lambda v, qs: '/'.join(f'{at(sorted(v), q):.1f}' for q in qs)
marks = [l.split() for l in open(f'{work}/phases')]
for (name, a, t0), (_, b, t1) in zip(marks[::2], marks[1::2]):
    part, pressed = rows[int(a):int(b)], [ms for t, ms in keys if int(t0) <= t < int(t1)]
    came = [ms for ms in pressed if not math.isnan(ms)]
    if len(part) < 20 or len(came) < 20:
        sys.exit(f'FAIL: {name}: {len(part)} pictures, {len(came)} keys')
    print(f'{name}: keys {show(came, (.5, .95, 1))} ms ({len(came)}, {len(pressed) - len(came)} lost), '
          f'{len(part) / (int(t1) - int(t0)) * 1e9:.1f} pictures/s, capture to decoded '
          f'{show([(r[5] + r[6] - r[3]) / 1e6 for r in part], (.5, .95, .99))} ms, '
          f'longest gap {max(y[11] - x[11] for x, y in zip(part, part[1:])) / 1e6:.0f} ms')
PY
