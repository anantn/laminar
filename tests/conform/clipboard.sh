#!/bin/bash
# Copy and paste between two private X11 displays with a session between them.
# Needs Xvfb and xclip. Usage: clipboard.sh TEST-BINARY (cargo test --no-run -p laminar-live --lib)
set -euo pipefail
test=$(realpath "$1")
work=$(mktemp -d)
unset DISPLAY WAYLAND_DISPLAY XAUTHORITY
export HOME=$work XDG_CACHE_HOME=$work/cache XDG_RUNTIME_DIR=$work
pids=()
trap 'kill "${pids[@]}" 2>/dev/null; wait; rm -rf "$work"' EXIT
display() {
  exec {n}<>"$work/$1"
  Xvfb -displayfd "$n" -screen 0 640x480x24 -nolisten tcp 2>/dev/null &
  pids+=($!)
  for _ in {1..50}; do [[ -s $work/$1 ]] && break; sleep .1; done
  echo "Display :$(cat "$work/$1") for the $1"
}
display viewer
display host
CLIP_VIEWER=:$(cat "$work/viewer") CLIP_HOST=:$(cat "$work/host") \
  timeout 60 "$test" --ignored --nocapture programs_copy_and_paste_between_displays
