#!/bin/bash
# Dictation with the real Linux host and the real Deck viewer on one Linux
# machine: private screens, a private sound server and a private home.
# Recorded speech is the microphone, and a window of ours reads what is typed.
# dictation.sh HOST VIEWER TYPE MODEL SPEECH.wav OUTDIR
# HOST has speech-0.6.0 beside it. TYPE is linux_type.cpp. MODEL is the .gguf.
set -euo pipefail
host=$(realpath "$1") viewer=$(realpath "$2") type=$(realpath "$3") model=$(realpath "$4") speech=$(realpath "$5")
mkdir -p "$6"
out=$(realpath "$6") work=$(mktemp -d)
export HOME=$work XDG_RUNTIME_DIR=$work PULSE_SERVER="unix:$work/socket" address=127.0.0.1:49958
unset XDG_DATA_HOME XDG_CACHE_HOME XDG_CONFIG_HOME DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY
mkdir -p "$work/.laminar" "$work/.cache" "$work/.local/share/laminar/Dictation"
chmod 700 "$work/.laminar"
ln -s "$model" "$work/.local/share/laminar/Dictation/"
# The newest first: a host whose screen goes away before it hangs.
finish() {
  for p in $(jobs -p | tac); do kill "$p" 2>/dev/null && wait "$p" || true; done
  rm -rf "$work"
}
trap finish EXIT
# A sound server for each side, as on two machines.
sound() {
  pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
    -L "module-null-sink sink_name=voice" -L "module-null-sink sink_name=speakers" \
    -L "module-native-protocol-unix socket=$1 auth-anonymous=1" 2>>"$out/pulse.log" &
}
sound "$work/socket"
sound "$work/host"
Xvfb :71 -screen 0 1280x720x24 -nolisten tcp 2>/dev/null &
Xvfb :72 -screen 0 1280x800x24 -nolisten tcp 2>/dev/null &
for _ in {1..50}; do pactl info >/dev/null 2>&1 && break; sleep .1; done
pactl set-default-source voice.monitor
pactl set-default-sink speakers
"$host" --dictation on >/dev/null
DISPLAY=:71 "$type" 90 >"$out/typed.txt" &
sleep 1
DISPLAY=:71 PULSE_SERVER="unix:$work/host" "$host" :71 "$address" --pair --pair-auto </dev/null 2>"$out/host.log" >&2 &
for _ in {1..50}; do code=$(grep -aoP '^Pair \K\d+' "$out/host.log" || true); [[ $code ]] && break; sleep .1; done
export DISPLAY=:72
SDL_AUDIO_INCLUDE_MONITORS=1 SDL_VIDEO_DRIVER=x11 "$viewer" --computer=$address --code="$code" --cpu-video >"$out/viewer.log" 2>&1 &
sleep 6
shot() { import -window root "$out/$1.png"; }
window=$(xdotool search --name . | tail -1)
xdotool windowfocus "$window"
chord() { xdotool key Control_L; sleep .12; xdotool key Control_L; sleep .2; xdotool key "$1"; }
chord d
sleep 12 # the graphics card may be new to this
shot listening
paplay --device=voice "$speech" &
sleep 2
shot speaking
wait $!
xdotool key Return # must land after the last word
sleep 3
chord d
sleep 1
shot after
cat "$out/typed.txt"
echo
