#!/bin/bash
# Do the Swift files of every Apple program compile together? Types only, at a low
# priority. About 5 s. Builds nothing. The -test ones are the versions for trials
# (FIXTURE=1): the apps in the simulator and Laminar Trial.app.
#   clients/apple/check.sh [ios tvos macos host ios-test tvos-test host-test]
set -uo pipefail
cd "$(dirname "$0")/../.."
export CHECK=1
[[ $# -gt 0 ]] || set -- ios tvos macos host ios-test tvos-test host-test
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
for what in "$@"; do
  script=(clients/apple/apple.sh "${what%-test}")
  [[ $what == host* ]] && script=(hosts/mac/host.sh)
  fixture=0
  [[ $what == *-test ]] && fixture=1
  FIXTURE=$fixture taskpolicy -c utility bash "${script[@]}" >"$out/$what" 2>&1 &
  echo $! >"$out/$what.pid"
done
code=0
for what in "$@"; do
  wait "$(cat "$out/$what.pid")" && continue
  code=1
  echo "the Apple $what program doesn't compile:"
  grep -E '^[^ ].*error:' "$out/$what" | sort -u | head -8 | grep . || tail -8 "$out/$what"
done
exit $code
