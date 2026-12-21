#!/bin/bash
# Linux and Steam Deck: the viewer's microphone code, recording a generated
# tone from a virtual input on a sound server of its own. The machine's own
# sound server and its microphones are never touched. Pass the built example:
#   cargo build --release -p laminar-desktop --example mic
# SDL picks the sound driver, as in the app: PipeWire on the Deck. Its plain
# PulseAudio driver loses sound when the server sends small fragments, so the
# sink runs at 48 kHz there.
set -euo pipefail
test=$(realpath "$1")
work=$(mktemp -d)
export HOME=$work XDG_RUNTIME_DIR=$work XDG_CONFIG_HOME=$work XDG_STATE_HOME=$work
export PULSE_SERVER="unix:$work/pulse/native" SDL_VIDEO_DRIVER=dummy
export DBUS_SESSION_BUS_ADDRESS="unix:path=$work/none"
unset PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
mkdir -m 700 "$work/pulse"
trap 'kill $(jobs -p) 2>/dev/null; sleep .5; kill -9 $(jobs -p) 2>/dev/null || true; rm -rf "$work"' EXIT
if command -v pulseaudio >/dev/null; then
  pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
    -L "module-native-protocol-unix socket=$work/pulse/native auth-anonymous=1" 2>"$work/log" &
else
  pipewire 2>"$work/log" &
  for _ in {1..50}; do [[ -S $work/pipewire-0 ]] && break; sleep .1; done
  wireplumber -p policy 2>>"$work/log" & # links streams, opens no hardware
  pipewire-pulse 2>>"$work/log" &
fi
for _ in {1..50}; do pactl info >/dev/null 2>&1 && break; sleep .1; done
pactl load-module module-null-sink sink_name=tone rate=48000 >/dev/null
pactl load-module module-remap-source master=tone.monitor source_name=voice source_properties=device.description=TestVoice >/dev/null
echo "sources on the private server: $(pactl list short sources | cut -f2 | xargs)"
python3 - <<'PY' | pacat --raw --format=float32le --rate=48000 --channels=1 --latency-msec=20 -d tone &
import array, math, sys
b = array.array('f', (.25 * math.sin(i * math.tau * 440 / 48000) for i in range(1200))).tobytes()
try:
    while True: sys.stdout.buffer.write(b)
except BrokenPipeError: pass
PY
sleep 1
"$test" TestVoice || { tail -5 "$work/log"; exit 1; }
