#!/bin/bash
# A host must end when its X server goes away, in a session or idle, so that it
# is started again. On Linux with an NVIDIA GPU:
#   tests/conform/linux_display_gone.sh HOST ADDRESS:PORT [DECK_VIEWER]
set -euo pipefail
host=$(realpath "$1") address=$2 viewer=${3:+$(realpath "$3")}
dir=$(mktemp -d)
children=()
finish() {
  kill -9 "${children[@]}" 2>/dev/null || true
  rm -r "$dir"
}
trap finish EXIT
mkdir "$dir/host" "$dir/viewer"
Xvfb :193 -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 & screen=$!
Xvfb :194 -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 & children+=($screen $!)
sleep 1
export LAMINAR_TRIAL=display-gone
DISPLAY=:193 HOME=$dir/host "$host" :193 "$address" --pair --pair-auto >"$dir/host.log" 2>&1 & pid=$!
children+=($pid)
sleep 3
if [[ $viewer ]]; then
  code=$(sed -n 's/^Pair //p' "$dir/host.log" | head -1 | tr -dc 0-9)
  (cd "$(dirname "$viewer")"; DISPLAY=:194 HOME=$dir/viewer XDG_DATA_HOME=$dir/viewer SDL_AUDIODRIVER=dummy \
    exec "$viewer" --deck --window=1280x800 --computer="$address" --code="$code") >"$dir/viewer.log" 2>&1 & children+=($!)
  for _ in {1..20}; do
    grep -q "viewer streaming" "$dir/host.log" && break
    sleep 1
  done
  grep -q "viewer streaming" "$dir/host.log" || { echo "FAIL: no session"; exit 1; }
fi
kill -9 $screen
for _ in {1..5}; do
  sleep 1
  kill -0 $pid 2>/dev/null || { echo "PASS: the host ended"; exit; }
done
echo "FAIL: the host still runs, and holds its port"
exit 1
