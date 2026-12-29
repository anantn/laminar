#!/bin/bash
# New devices and a whole Linux host on a private X11 display: a device that a
# paired phone lets in (the phone uses the code that --pair --pair-auto opens for
# tests), a wrong code and a right one typed with --pair, and what removing that
# phone takes along. Loopback only, about 20 s. Needs Xvfb.
#   letting-in.sh LAMINAR NEWCOMER PHONE   (the host, two examples of laminar-live)
set -euo pipefail
host=$(realpath "$1") new=$(realpath "$2") phone=$(realpath "$3")
work=$(mktemp -d)
unset DISPLAY WAYLAND_DISPLAY XAUTHORITY LAMINAR_SHARE_SOCK
export HOME=$work XDG_CACHE_HOME=$work/cache XDG_RUNTIME_DIR=$work LAMINAR_TRIAL=1
at=127.0.0.1:29977  # under 32768, where Linux takes none for outgoing connections
pids=()
trap 'code=$?; kill "${pids[@]}" 2>/dev/null; wait; [ $code = 0 ] || tail -n 40 "$work"/*.log; rm -rf "$work"' EXIT
cd "$work"
until_line() { # FILE PATTERN: the last line that has it
  for _ in {1..200}; do grep -aE "$2" "$1" 2>/dev/null | tail -1 | grep . && return; sleep .1; done
  echo "never came: $2 in $1" >&2; return 1
}
fails() { if "$@" >>fails.log 2>&1; then echo "should have failed: $*" >&2; exit 1; fi; }
exec {n}<>display
Xvfb -displayfd "$n" -screen 0 640x480x24 -nolisten tcp 2>xvfb.log & pids+=($!)
for _ in {1..50}; do [[ -s display ]] && break; sleep .1; done
d=:$(cat display)
"$host" "$d" $at --pair --pair-auto --no-audio >host.log 2>&1 & pids+=($!)
until_line host.log 'listening on' >/dev/null
fails "$new" again $at /dev/null

echo "1. A device that a paired phone lets in"
eight=$(until_line host.log '^Pair [0-9]{8}$' | cut -d' ' -f2)
"$new" qr given >qr.log 2>&1 & qr=$!
text=$(until_line qr.log '^qr ' | cut -d' ' -f2-)
"$phone" "$text" $at "$eight" 1
wait $qr
until_line qr.log 'Test phone added 1' 
"$new" again $at given
"$host" "$d" $at --list-viewers | tee viewers
grep -q 'Test TV (added by Test phone)' viewers
echo "2. A code typed on the computer"
"$new" code $at tv >tv.log 2>&1 & tv=$!
first=$(until_line tv.log '^code' | cut -d' ' -f2)
until_line host.log 'shows a 4-digit code' >/dev/null
wrong=0000; [ "$first" != 0000 ] || wrong=0001
"$host" --pair $wrong || true
for _ in {1..100}; do second=$(until_line tv.log '^code' | cut -d' ' -f2); [ "$(grep -c ^code tv.log)" = 2 ] && break; sleep .1; done
[ "$(grep -c ^code tv.log)" = 2 ]
# The device shows its code before it dials. Until the host knows it, --pair says "No device is asking".
for _ in {1..50}; do "$host" --pair "$second" 2>pair.log && break; grep -q 'No device is asking' pair.log; sleep .1; done
wait $tv
"$new" again $at tv
echo "3. Removing the phone removes that device, not the other"
"$host" "$d" $at --remove-viewer "$(grep 'Test phone$' viewers | cut -c1-16)"
sleep 1.5
# The host may look at its list only when that device dials, and then refuses the session.
"$new" again $at given >>fails.log 2>&1 || true
sleep 1
fails "$new" again $at given
"$new" again $at tv
log=$HOME/.laminar/laminar.log
grep -q "Device $(grep 'Test phone$' viewers | cut -c1-16) removed with --remove-viewer$" "$log"
grep -q "Device $(grep 'Test TV' viewers | cut -c1-16) removed too, as that one let it in$" "$log"
[ "$(grep -c 'Device .* removed' "$log")" = 2 ]
echo "4. A list that can't be read is never written over"
list=$(find "$HOME/.laminar" -name 'host-*' ! -name '*.lock' ! -name '*.screen' -type f)
cp "$list" kept && echo damaged >"$list" && cp "$list" damaged
fails "$host" "$d" $at --remove-viewer "$(grep 'Test phone$' viewers | cut -c1-16)"
"$new" again $at tv >>fails.log 2>&1 || true
cmp "$list" damaged
cp kept "$list.new" && chmod 600 "$list.new" && mv "$list.new" "$list"
# As above, the first dial may find the host with what it read before.
"$new" again $at tv >>fails.log 2>&1 || true
sleep 1
"$new" again $at tv
echo ok
