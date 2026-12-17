#!/bin/bash
# Try mouse and keys on this Mac's real screen: clicks at six places, a drag, a
# scroll and two keys at several sizes, for about 2 minutes. They go only to a
# white window of the test's own that covers the screen; the trial host refuses
# anything else (--input-window). Only when nobody is using the Mac:
#   hosts/mac/input-trial.sh --screen-is-free [phone]
# With `phone` it taps from the iPhone Duo simulator instead (build the app with
# FIXTURE=1 EMULATE=0 SIM_ONLY=1 clients/apple/apple.sh ios).
set -uo pipefail
cd "$(dirname "$0")/../.."
[[ ${1:-} == --screen-is-free ]] || { sed -n '2,8p' "$0"; exit 2; }
app="$HOME/Applications/Laminar Trial.app"
exe="$app/Contents/MacOS/laminar-host"
address=127.0.0.1:49785
view=target/ci/screen-view
probe=target/ci/screen-probe
[[ -x $view && -x $probe && -d target/emulation/Trial.app ]] || { echo "Run hosts/mac/screen-trial-build.sh first." >&2; exit 1; }
live=$(pgrep -f '^/Users/[^/]*/Applications/Laminar Host.app/Contents/MacOS/laminar-host ' | head -1)
if [[ -n $live ]] && lsof -nP -a -p "$live" -iUDP 2>/dev/null | grep UDP | grep -qv '127.0.0.1:'; then echo "A viewer is connected to this Mac. Stopping." >&2; exit 1; fi
if pgrep -f "^$app/Contents/MacOS/" >/dev/null; then echo "A trial is already running." >&2; exit 1; fi
rsync -a --delete target/emulation/Trial.app/ "$app/"
codesign --verify --strict "$app" || exit 1
out=out/input-trial/$(date +%Y%m%d-%H%M%S)
mkdir -p "$out"
out=$(cd "$out" && pwd)
mkfifo -m 600 "$out/code"
failed=0
say(){ echo "$(date +%T) $*" | tee -a "$out/steps.txt"; }
finish(){
  trap - EXIT INT TERM
  pkill -f "^$exe --desktop virtual .*$out"
  "$exe" --restore-screen
  kill "$probe_pid" 2>/dev/null
  rm -f "$out/code" "$out/saved"
  say "done, $failed failed. Results in $out"
  exit $((failed > 0))
}
"$probe" --input > "$out/window.txt" 2>&1 &
probe_pid=$!
trap finish EXIT INT TERM
sleep 2
# Without the session hook, so its sessions are never counted as the owner's.
open -n "$app" --env LAMINAR_TRIAL=input --stdout "$out/host.out" --stderr "$out/host.err" --args \
  --desktop virtual --control --input-window $probe_pid --pair-auto --bind $address --trial-pipe "$out/code" --report-dir "$out"
code=$(timeout 15 cat "$out/code") || { say "FAILED: no host"; failed=1; finish; }
if [[ ${2:-} == phone ]]; then
  # The iPhone Duo simulator taps five places of its picture (--tap-test), and
  # each red square must be under the tap on the phone's own screen. Display 3 is the inner one.
  sim=${SIM:-$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')} id=in.kix.laminar.net5
  xcrun simctl bootstatus "$sim" -b > /dev/null
  xcrun simctl install "$sim" target/live/iphonesimulator/Laminar.app
  xcrun simctl terminate "$sim" "$id" 2>/dev/null
  xcrun simctl launch --stderr="$out/phone.log" "$sim" "$id" --connect "$address" --forget --code "$code" --tap-test > /dev/null
  for ((i = 1, n = 0; i <= 5 && n < 120; n++)); do
    if [[ $(grep -c '^tap,' "$out/phone.log") -ge $i ]]; then
      sleep 1.5
      xcrun simctl io "$sim" screenshot --display=3 "$out/tap$i.png" 2>/dev/null
      i=$((i + 1))
    fi
    sleep 0.5
  done
  xcrun simctl terminate "$sim" "$id" 2>/dev/null
  grep -a '^INPUT 1 ' "$out/window.txt"
  grep -a REFUSED "$out/host.out" | sort | uniq -c | head
  uv run --quiet --with pillow --with numpy python3 - "$out" <<'PY' || failed=$((failed + 1))
import sys, numpy, PIL.Image
out, bad = sys.argv[1], 0
taps = [l.strip().split(",") for l in open(out + "/phone.log") if l.startswith("tap,")]
for i, (_, x, y, inside, wide) in enumerate(taps, 1):
    a = numpy.asarray(PIL.Image.open(f"{out}/tap{i}.png").convert("RGB")).astype(int)
    k = a.shape[1] / float(wide)
    ys, xs = numpy.nonzero((a[..., 0] > 200) & (a[..., 1] < 80) & (a[..., 2] < 80))
    at = (xs.mean() / k, ys.mean() / k) if len(xs) > 20 else None
    ok = at and max(abs(at[0] - float(x)), abs(at[1] - float(y))) < 2
    bad += not ok
    print("ok" if ok else "WRONG", "tap", x, y, "square", at, a.shape)
sys.exit(bad > 0 or len(taps) != 5)
PY
  finish
fi
# name width height scale screen
try(){
  local from
  from=$(wc -l < "$out/window.txt")
  LAMINAR_TRIAL=input INPUT_VIEW="$address $code $out/saved $2 $3 $4 $5" timeout 60 "$view" --ignored --exact nat::conform::input_viewer \
    --nocapture > "$out/$1.txt" 2>&1 || failed=$((failed + 1))
  tail -n +$((from + 1)) "$out/window.txt" > "$out/$1-window.txt"
  python3 - "$out/$1.txt" "$out/$1-window.txt" "$4" "$5" > "$out/$1-check.txt" <<'PY' || failed=$((failed + 1))
import sys
sent = [l.split()[2:] for l in open(sys.argv[1], errors="replace") if l.startswith("TRIAL click")]
got = [l.split() for l in open(sys.argv[2], errors="replace") if l.startswith("INPUT")]
scale = 1 if sys.argv[4] == "1" else min(2, int(sys.argv[3]))
down = [(int(g[2]), int(g[3])) for g in got if g[1] == "1"]
bad = 0
for (x, y), at in zip(sent, down):
    want = int(x) / scale, int(y) / scale
    if max(abs(at[0] - want[0]), abs(at[1] - want[1])) > 1.5:
        bad += 1
        print("WRONG", at, "for", want)
def need(name, ok):
    global bad
    if not ok:
        bad += 1
        print("MISSING", name)
need("six clicks and the drag's press", len(down) == len(sent) + 1 == 7)
need("right click", sum(g[1] == "3" for g in got) == 1)
need("drag", sum(g[1] == "6" for g in got) >= 5)
need("scroll", any(g[1] == "22" and int(g[6]) != 0 for g in got))
keys = "".join(g[6] for g in got if g[1] == "10" and len(g) > 6)
need("typed ab", keys == "ab")
print("window: clicks", down, "keys", keys)
sys.exit(bad > 0)
PY
  say "$1: $(grep -ac 'TRIAL ok' "$out/$1.txt") of 6 squares where they were clicked; $(tr '\n' ';' < "$out/$1-check.txt" | cut -c1-300)"
}
try ultrawide 3440 1440 1 2
try desktop 2560 1440 1 0
try mac 3024 1964 2 2
try phone 2304 1536 2 2
try small 1920 1080 1 2
try own 1920 1080 1 1
grep -a REFUSED "$out/host.out" | sort | uniq -c | head
finish
