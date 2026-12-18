#!/bin/bash
# Look across checkouts. Never terminate another run or check owner activity.
set -euo pipefail
if [[ -n ${OUT:-} && -e "$OUT/STOP" ]]; then
  echo "Stopping between captures at request of $OUT/STOP" >&2
  exit 1
fi
procs=$(ps -axo pid=,ppid=,command=)
# A background scoring subshell inherits the gate's command line. Its
# exact PID is known to the parent, unlike an independent rig process.
if awk -v me="$$" -v parent="$PPID" -v scorers=" $* " '
  $2 == parent && index(scorers, " " $1 " ") {next}
  $1 != me && $1 != parent && ($3 ~ /\/Laminar$/ && /CoreSimulator/ ||
    $3 ~ /\/Applications\/Laminar$/ && /\/Applications\/Laminar Trial.app\/Contents\/MacOS\// ||
    $3 ~ /\/examples\/relay$/ || $3 ~ /\/simctl$/ && /recordVideo/ ||
    $3 ~ /(^|\/)(ba|z)?sh$/ && $4 ~ /(^|\/)(tests\/apple|clients\/apple)\/(gate|emulate|matrix|compare)\.sh$/) {
      print "Active rig process", $1, $3 > "/dev/stderr"; busy=1
    } END {exit !busy}' <<<"$procs"; then exit 1; fi
