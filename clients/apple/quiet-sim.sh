#!/bin/bash
# Makes booted simulators silent, by their own volume. The Mac's stays as it is.
# Without this, their menu sounds play on the Mac and in every session with it.
set -euo pipefail
[[ $# -gt 0 ]] || { echo "usage: quiet-sim.sh DEVICE_UDID ..." >&2; exit 2; }
for device in "$@"; do
  # getenv fails on a shut down device.
  file=$(xcrun simctl getenv "$device" SIMULATOR_AUDIO_SETTINGS_PATH)
  plutil -replace sim_volume -integer 0 "$file"
  plutil -replace sim_ringer_state -integer 0 "$file"
done
