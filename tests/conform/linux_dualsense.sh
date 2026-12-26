#!/bin/bash
# From the workspace root, on Linux with Docker. IMAGE can be any. Runs as root in
# a throwaway container. The kernel loads uhid and hid-playstation for it and
# keeps them until the next restart.
set -euo pipefail
mkdir -p target/linux
g++ -std=c++20 -O1 -Wall -Wextra -static -Icore/live/include tests/conform/linux_dualsense.cpp -o target/linux/dualsense
# Already in the throwaway container (tests/wayland/box.sh).
if [[ $1 == --inside && -f /.dockerenv ]]; then exec target/linux/dualsense; fi
raw=$(awk '$2 == "hidraw" {print $1}' /proc/devices)
exec docker run --rm --pull never --network none --user 0 --entrypoint /test/dualsense --device /dev/uhid \
  --device-cgroup-rule 'c 13:* rw' ${raw:+--device-cgroup-rule "c $raw:* rwm"} \
  -v /dev/input:/dev/input:ro -v "$PWD/target/linux:/test:ro" "$1"
