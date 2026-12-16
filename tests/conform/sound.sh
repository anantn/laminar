#!/bin/bash
# The host's sound on a busy computer, from a private Pulse server (Linux).
# Build tests/conform/sound.cpp first; pass its path.
set -euo pipefail
test=$(realpath "$1")
work=$(mktemp -d)
export HOME=$work XDG_RUNTIME_DIR=$work PULSE_SERVER="unix:$work/socket" PULSE_SOURCE=laminar_test.monitor
mkdir -m 700 "$work/.laminar"
pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
  -L "module-null-sink sink_name=laminar_test rate=48000" \
  -L "module-native-protocol-unix socket=$work/socket auth-anonymous=1" 2>"$work/pulse.log" &
trap 'kill %1; wait; rm -rf "$work"' EXIT
for _ in {1..50}; do pactl info >/dev/null 2>&1 && break; sleep .1; done
"$test" 0 0
"$test" 16 94
"$test" 45 0
"$test" 45 150
