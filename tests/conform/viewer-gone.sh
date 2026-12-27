#!/bin/bash
# A viewer that vanishes without a goodbye, on a private X11 display: one that comes
# back while the host still waits has its picture at once, and SIGTERM ends the host
# during that wait too. Loopback only, about 45 s. Needs Xvfb and OpenH264.
#   viewer-gone.sh LAMINAR NEWCOMER   (the host, an example of laminar-live)
set -euo pipefail
host=$(realpath "$1") new=$(realpath "$2")
work=$(mktemp -d)
unset DISPLAY WAYLAND_DISPLAY XAUTHORITY LAMINAR_SHARE_SOCK
export HOME=$work XDG_CACHE_HOME=$work/cache XDG_RUNTIME_DIR=$work LAMINAR_TRIAL=1 LAMINAR_CLIPBOARD=none LAMINAR_NO_HARDWARE=1
at=127.0.0.1:49978
pids=()
trap 'code=$?; kill -9 "${pids[@]}" 2>/dev/null; wait; [ $code = 0 ] || tail -n 40 "$work"/*.log; rm -rf "$work"' EXIT
cd "$work"
wait_for() { for _ in {1..100}; do "$@" && return; sleep .1; done; echo "never: $*" >&2; return 1; }
streams() { [ "$(grep -c 'viewer streaming · [0-9]*×' host.log)" -ge "$1" ]; }
mkfifo display
exec {n}<>display
Xvfb -displayfd "$n" -screen 0 1280x720x24 -nolisten tcp 2>xvfb.log & pids+=($!)
read -r -u "$n" d
"$host" ":$d" $at --pair --pair-auto --no-audio >host.log 2>&1 & host=$!; pids+=($host)
wait_for grep -q '^Pair [0-9]' host.log
come() { "$new" screen $at "$1" device 1 1280 720 1 - 200 wait 200 >viewer.log 2>&1 & viewer=$!; pids+=($viewer); }
come "$(sed -n 's/^Pair //p' host.log | head -1)"
wait_for streams 1
sleep 3
kill -STOP $viewer
sleep 12
echo "1. It comes back after 12 s"
come -
wait_for streams 2
sleep 3
kill -STOP $viewer
# The connection counts as lost after about 20 s, and the host waits for 30.
sleep 25
kill -0 $host
echo "2. SIGTERM, 25 s after it vanished"
kill $host
for _ in {1..20}; do kill -0 $host 2>/dev/null || { echo ok; exit 0; }; sleep .1; done
echo "The host still runs" >&2
exit 1
