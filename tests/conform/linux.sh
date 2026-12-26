#!/bin/bash
set -euo pipefail
# Never inherit a desktop display or an existing Pulse server for the fixture.
if [[ ${1:-} != --inside-xvfb ]]; then
  exec xvfb-run -a -n 177 -s "-screen 0 1920x1080x24 -nolisten tcp" bash "$0" --inside-xvfb
fi
: "${DISPLAY:?}" "${XDG_RUNTIME_DIR:?}" "${LINUX_ADDR:?}"
export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/laminar-pulse-$$" PULSE_SOURCE=laminar.monitor
children=()
finish() {
  for ((i=${#children[@]}-1; i>=0; i--)); do
    kill "${children[i]}" 2>/dev/null || true
    wait "${children[i]}" || true
  done
}
trap finish EXIT
pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
  -L 'module-null-sink sink_name=laminar rate=48000 channels=2' \
  -L "module-native-protocol-unix socket=${PULSE_SERVER#unix:}" &
children+=($!)
for i in {1..50}; do
  [[ -S ${PULSE_SERVER#unix:} ]] && break
  sleep .1
done
[[ -S ${PULSE_SERVER#unix:} ]] || exit 1
pacat --playback --latency-msec=40 --process-time-msec=5 --device=laminar --rate=48000 --channels=2 --format=s16le < target/linux/tone.pcm &
children+=($!)
case ${LINUX_APP:-pattern} in
  gpu) target/linux/gpu "${LINUX_HZ:-60}" & ;;
  pattern) target/linux/pattern & ;;
  *) exit 1 ;;
esac
children+=($!)
HOME="$(mktemp -d "$XDG_RUNTIME_DIR/host.XXXXXX")" target/linux/laminar "$DISPLAY" "$LINUX_ADDR" --pair --pair-auto --once
