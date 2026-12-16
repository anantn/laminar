#!/bin/bash
# Lose the Mac host's sound capture twice, as an audio daemon restart does, and
# time its return (about 30 s). It runs in the trial app, which already has
# Screen Recording, counts buffers and keeps none. Build that app first:
#   FIXTURE=1 EMULATE=0 bash hosts/mac/bundle.sh
set -euo pipefail
cd "$(dirname "$0")/../.."
src=target/emulation/Trial.app
fixed="$HOME/Applications/Laminar Trial.app"
team=${LAMINAR_TEAM:-$(git config laminar.team || true)}
[[ $team =~ ^[A-Z0-9]{10}$ ]] || { echo 'Set your Apple team: git config laminar.team ID' >&2; exit 1; }
codesign --verify --strict -R='identifier "in.kix.laminar.host" and anchor apple generic and certificate leaf[subject.OU] = "'"$team"'"' "$src"
if pgrep -f "^$fixed/Contents/MacOS/" >/dev/null; then echo "A trial is already running" >&2; exit 1; fi
ditto "$src" "$fixed"
log=target/sound-test.log
: >"$log"
open -n -W "$fixed" --stdout "$PWD/$log" --stderr "$PWD/$log" --args --sound-loss-test
grep -v '^link: closed' "$log"
grep -q '^PASS$' "$log"
