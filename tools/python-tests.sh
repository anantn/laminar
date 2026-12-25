#!/bin/bash
# Every Python test at once, about 40 s. Prints a line for each file that fails, with the
# end of what it said. Some measure time, so one that fails gets a second try, alone.
#   tools/python-tests.sh [FILE...]
# The gate's tests need numpy and Pillow: PYTHON names one that has them.
set -uo pipefail
cd "$(dirname "$0")/.."
python=${PYTHON:-python3}
"$python" -c 'import numpy, PIL' || { echo "the gate's tests need numpy and Pillow: set PYTHON"; exit 1; }
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
[[ $# -gt 0 ]] || set -- $(git ls-files '*/test_*.py')
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
try() {
  local dir=$(dirname "$1") log=$out/${1//\//-} code=0
  # The gate's tests read their files from the top folder, the others from their own.
  if [[ $dir == gate ]]; then
    "$python" -B -W ignore -m unittest discover -s gate -p "$(basename "$1")" >"$log" 2>&1 || code=$?
  else
    (cd "$dir" && "$python" -B -W ignore -m unittest "$(basename "$1" .py)") >"$log" 2>&1 || code=$?
  fi
  [[ $code -ne 0 ]] || return 0
  # A file whose tests are all left out ends with 5, or 1 when it says so as it loads.
  grep -q 'SkipTest' "$log" && ! grep -q '^FAILED\|^ERROR' "$log" && return 0
  [[ $code -eq 5 ]]
}
pids=()
for f in "$@"; do try "$f" & pids+=($!); done
code=0 i=0
for f in "$@"; do
  wait "${pids[i++]}" || again+=("$f")
done
for f in ${again[@]+"${again[@]}"}; do
  try "$f" && { echo "passed only at the second try: $f"; continue; }
  code=1
  echo "FAILED $f"
  tail -15 "$out/${f//\//-}"
done
[[ $code -ne 0 ]] || echo "$# files of Python tests passed"
exit $code
