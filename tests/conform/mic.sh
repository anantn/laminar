#!/bin/bash
# Voice end to end into a private Pulse server (Linux), with the modules the
# Steam container uses. Build tests/conform/mic.cpp first; pass its path.
set -euo pipefail
test=$(realpath "$1")
work=$(mktemp -d)
export HOME=$work XDG_RUNTIME_DIR=$work PULSE_SERVER="unix:$work/socket"
mkdir -m 700 "$work/.laminar"
pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
  -L module-always-sink -L module-suspend-on-idle -L "module-native-protocol-unix socket=$work/socket auth-anonymous=1" 2>"$work/pulse.log" &
trap 'kill %1; wait; rm -rf "$work"' EXIT
for _ in {1..50}; do pactl info >/dev/null 2>&1 && break; sleep .1; done
sinks() { pactl list short sinks | cut -f1,2; }
before=$(sinks)
"$test"
"$test" # a second host start replaces the source it left behind
for side in viewer host; do PAUSE=$side "$test"; done
USE=1 "$test"
for name in own other; do pactl load-module module-null-source source_name=$name >/dev/null; done
SWITCH=1 "$test"
SWITCH=2 "$test"
for m in $(pactl list short modules | awk '/module-null-source/ {print $1}'); do pactl unload-module "$m"; done
[[ $(sinks) == "$before" ]] || { echo "FAIL: the microphone changed the outputs"; exit 1; }
[[ $(pactl list short sources | grep -c laminar_mic) == 1 ]] || { echo "FAIL: not one laminar_mic source"; exit 1; }
none() { for m in $(pactl list short modules | awk '/module-pipe-source/ {print $1}'); do pactl unload-module "$m"; done; }
other() { pactl load-module module-pipe-source source_name=laminar_mic file="$work/old" source_properties=device.description=Laminar-Mic >/dev/null; }
# A host with another home was killed: its source goes, and ours is the default.
none; other
USE=1 "$test"
[[ $(pactl list short sources | grep -c laminar_mic) == 1 && $(pactl get-default-source) == laminar_mic ]] || { echo "FAIL: a dead host's source stayed"; exit 1; }
# One that runs keeps its own: ours gets another name, and is still the one watched.
none; other
flock "$work/old" sleep 60 &
sleep .2
SOURCE=laminar_mic.2 USE=1 "$test"
[[ $(pactl list short sources | grep -c laminar_mic) == 2 ]] || { echo "FAIL: a running host's source is gone"; exit 1; }
kill %2
