#!/bin/bash
# A real session with a virtual controller, on a Linux machine with Docker and
# an NVIDIA GPU. From the workspace root, after hosts/linux/build.sh:
#   tests/conform/linux_pad_session.sh ADDRESS:PORT IMAGE
# It prints a code. Then on the viewer's side:
#   LINUX_ADDR=ADDRESS:PORT LINUX_CODE=CODE cargo test -p laminar-live linux_pad_session -- --ignored --nocapture
# The container is thrown away. It exists because /dev/uinput belongs to root.
set -euo pipefail
address=$1 image=$2
g++ -std=c++20 -Wall -Wextra -static tests/conform/linux_pad_game.cpp -o target/linux/pad-game
dir=$(mktemp -d)
name=laminar-pad-test
finish() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  kill "${children[@]}" 2>/dev/null || true
  rm -r "$dir"
}
children=()
trap finish EXIT
Xvfb :178 -screen 0 1920x1080x24 -nolisten tcp -ac & children+=($!)
pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
  -L 'module-null-sink sink_name=laminar rate=48000 channels=2' \
  -L "module-native-protocol-unix socket=$dir/pulse auth-anonymous=1" & children+=($!)
sleep 1
docker run --rm --name "$name" --runtime nvidia --network host --ipc host --user 0 --entrypoint /bin/bash \
  -e NVIDIA_VISIBLE_DEVICES=all -e NVIDIA_DRIVER_CAPABILITIES=all -e HOME="$dir" -e XDG_RUNTIME_DIR="$dir" \
  -e PULSE_SERVER="unix:$dir/pulse" -e PULSE_SOURCE=laminar.monitor \
  --device /dev/uinput --device-cgroup-rule 'c 13:* rmw' -v /dev/input:/dev/input \
  -v /tmp/.X11-unix:/tmp/.X11-unix -v "$dir:$dir" -v "$PWD/target/linux:/test:ro" "$image" -c "
    chmod 666 /dev/uinput # the container's own node
    setpriv --reuid $(id -u) --regid $(id -g) --clear-groups timeout 100 /test/laminar :178 $address --pair --pair-auto --once 2>&1 & timeout 95 /test/pad-game; result=\$?
    wait -n; exit \$result"
