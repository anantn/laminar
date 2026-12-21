#!/bin/bash
# Dictation from the phone app, end to end, against a host on this Mac with
# the real recognizer. The voice is a file (out/dict/source.wav, made with
# `say -o`), fed by the audio fixture: no microphone, no permission, no
# sound from the speakers, no window. The script presses Dictate, speaks a
# sentence, pauses, presses Delete in the middle of the second (a
# correction: it must come after that sentence), stalls the host for 2 s in
# the third (a network gap), and ends the session during the fourth.
# Needs the EMULATE=0 simulator build (SKIP_BUILD=1 reuses it), the host
# built from tests/harness/examples/dictate_host.cpp, and dictation switched
# on in DICTATION_HOME. Prints what the host typed and what the app showed.
set -euo pipefail
cd "$(dirname "$0")/../.."
sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')}
id=in.kix.laminar.net5 out=${OUT:-out/dict}
lib=${SPEECH_LIBRARY:?a folder that tools/speech.sh mac filled}
home=${DICTATION_HOME:?a home folder where dictation is on}
[[ ${SKIP_BUILD:-0} == 1 ]] || EMULATE=0 bash clients/apple/emulation/build.sh
rm -f "$out/host.log" "$out/app.log"
HOME=$home "$out/dictate-host" 127.0.0.1:52417 "$lib" 90 >"$out/host.log" 2>&1 &
host=$!
trap 'kill -CONT $host 2>/dev/null; kill $host 2>/dev/null || true' EXIT
xcrun simctl boot "$sim" 2>/dev/null || true
xcrun simctl bootstatus "$sim" -b >/dev/null
xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
docs=$(xcrun simctl get_app_container "$sim" "$id" data)/Documents
mkdir -p "$docs"; cp "$out/source.wav" "$docs/source.wav"; rm -f "$docs/down.f32" "$docs/epoch.txt"
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
xcrun simctl launch --stderr="$PWD/$out/app.log" "$sim" "$id" --connect 127.0.0.1:52417 --forget --code 12345678 \
  --audio-test --dictation-script "3:dictate,16.2:key8,29.5:end" >/dev/null
for _ in $(seq 100); do grep -q 'SESSION .* open' "$out/host.log" && break; sleep 0.2; done
sleep 21.8; kill -STOP $host; sleep 2; kill -CONT $host
sleep 14
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
open=$(grep -m1 'SESSION .* open' "$out/host.log" | cut -d' ' -f2)
echo "-- the host (seconds from the session's start):"
python3 - "$out/host.log" "$open" <<'P'
import sys
start=int(sys.argv[2]); runs=[]
for l in open(sys.argv[1], errors='replace'):
    p=l.split()
    if not p: continue
    if p[0]=='SESSION': runs.append([(int(p[1])-start)/1000, 'session '+p[2]]); continue
    if p[0]!='TYPED': continue
    t=(int(p[1])-start)/1000; k=int(p[2]); c='<Delete>' if k==8 else '<Return>' if k==13 else chr(k)
    if runs and runs[-1][1].startswith('typed ') and t-runs[-1][2]<0.5: runs[-1][1]+=c; runs[-1][2]=t
    else: runs.append([t, 'typed '+c, t])
for r in runs: print(f"  {r[0]:6.2f} {r[1]}")
P
echo "-- the app:"
tr -d '\000' <"$out/app.log" | grep -a '^dictation-test' | while read -r _ t rest; do
  printf '  %6.2f %s\n' "$(echo "($t - $open) / 1000" | bc -l)" "$rest"; done
typed=$(grep -a '^TYPED' "$out/host.log" | awk '{printf "%c", $3}')
ended=$(grep -m1 'SESSION .* ended' "$out/host.log" | cut -d' ' -f2)
late=$(awk -v e="$ended" '$1=="TYPED" && $2>e' "$out/host.log" | wc -l | tr -d ' ')
[[ $typed == *"quarterly report to the team by Friday."* && $typed == *"water the plants on the balcony."* \
  && $late == 0 ]] && echo "duo dictation test passed" || { echo "duo dictation test FAILED"; exit 1; }
