#!/bin/bash
# clients/apple/emulate.sh cell-fit   (SEED=2 OUT=... SKIP_BUILD=1 optional)
set -euo pipefail
cd "$(dirname "$0")/../.."
profile=$(basename "${1:?profile}" .toml)
# macOS remembers screen-capture approval per app *path*. Every trial build
# runs from one fixed path so the owner approves it once, ever.
fixed="$HOME/Applications/Laminar Trial.app"
scenario=${SCENARIO:-mixed}
if [[ ${IDLE_MINUTE:-0} == 1 ]]; then scenario=idle; fi
export EMULATE=0
if [[ $profile != compare ]]; then
  case "$scenario" in mixed|idle) EMULATE=1;; esac
  if [[ ${SKIP_BUILD:-0} != 1 ]]; then SCENARIO="$scenario" bash clients/apple/emulation/build.sh; fi
fi
[[ $(cat target/emulation/mode) == "$EMULATE" ]] || { echo 'Rebuild the matching fixture' >&2; exit 1; }
src="$PWD/target/emulation/Trial.app"
# The Apple developer team that signs the trial host: git config laminar.team YOURTEAMID
team=${LAMINAR_TEAM:-$(git config laminar.team || true)}
[[ $team =~ ^[A-Z0-9]{10}$ ]] || { echo 'Set your Apple team: git config laminar.team ID' >&2; exit 1; }
verify_host(){
  codesign --verify --strict -R='identifier "in.kix.laminar.host" and anchor apple generic and certificate leaf[subject.OU] = "'"$team"'" and certificate leaf[field.1.2.840.113635.100.6.1.12] exists' "$1"
}
verify_host "$src"
if pgrep -f "^$fixed/Contents/MacOS/" >/dev/null; then
  echo "A trial is already running at $fixed" >&2
  exit 1
fi
# Match the build exactly: leftovers from another build break the seal.
mkdir -p "$fixed"
rsync -a --delete "$src/" "$fixed/"
verify_host "$fixed"
launch(){
  open -n "$fixed" --stdout "$dir/host.out" --stderr "$dir/host.err" \
    --env "LAMINAR_LOG=$dir" --env "LAMINAR_LEDGER=$dir/ledger.csv" --args --report-dir "$dir" "$@"
  sleep 1
  pid=$(pgrep -f "^$fixed/Contents/MacOS/laminar-host .*--report-dir $dir") || { cat "$dir/host.out" >&2; exit 1; }
}
if [[ $profile == compare ]]; then
  dir=$LAMINAR_LOG
  shift
  launch --desktop main --view-only "$@"
  echo "$pid"
  exit
fi
if [[ $scenario == tvos ]]; then
  sim=$(xcrun simctl list devices available | awk -F '[()]' '/Apple TV 4K .*at 1080p/{print $6; exit}')
else
  sim=$(xcrun simctl list devices available | awk -F '[()]' '/ iPhone Duo \(/{print $2; exit}')
fi
[[ -n "$sim" ]] || { echo 'No matching simulator' >&2; exit 1; }
xcrun simctl bootstatus "$sim" -b
id=in.kix.laminar.net5
seed=${SEED:-1}
dir=${OUT:-out/emulation/$profile-$seed-$(date +%s)}
mkdir -p "$(dirname "$dir")"
mkdir -m 700 "$dir"
dir=$(cd "$dir" && pwd)
echo "Emulation output in $dir"
if [[ $EMULATE == 1 && ${SCORE:-1} == 1 ]]; then
  if [[ ! -x target/score-env/bin/python ]]; then uv venv --python 3.13 target/score-env; fi
  uv pip install --python target/score-env/bin/python numpy==2.5.5 opencv-python-headless==5.1.0.95 av==19.1.0
fi
viewer=target/live/iphonesimulator/Laminar.app
if [[ $scenario == tvos ]]; then viewer=target/emulation/Laminar.app; fi
[[ $(plutil -extract LaminarEmulation raw "$viewer/Info.plist") == "$EMULATE" ]] || {
  echo 'Rebuild the matching simulator fixture' >&2; exit 1
}
family=1
if [[ $scenario == tvos ]]; then family=3; fi
[[ $(plutil -extract UIDeviceFamily.0 raw "$viewer/Info.plist") == "$family" ]] || {
  echo 'Rebuild the fixture for the matching simulator' >&2; exit 1
}
codesign --verify --strict "$viewer"
mkfifo -m 600 "$dir/fifo"
stop_video(){
  if [[ -n ${rec:-} ]]; then kill -INT "$rec" || true; wait "$rec" || true; rec=; fi
}
cleanup(){
  stop_video
  if [[ ${build_pid:-} ]]; then
    kill -TERM "$build_pid" 2>/dev/null || true
    wait "$build_pid" 2>/dev/null || true
    build_pid=
  fi
  if [[ ${relay:-} ]]; then
    kill "$relay" 2>/dev/null || true
    wait "$relay" 2>/dev/null || true
  fi
  if [[ -n ${pid:-} ]] && ps -p "$pid" -o command= | grep -Fq -- "--trial-pipe $dir/fifo"; then kill -TERM "$pid"; fi
  xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
  xcrun simctl uninstall "$sim" "$id" || true
}
trap cleanup EXIT
xcrun simctl install "$sim" "$viewer"
data=$(xcrun simctl get_app_container "$sim" "$id" data)/Documents
if [[ $scenario == tvos ]]; then data="${data%/Documents}/Library/Caches/$id"; fi
addr=127.0.0.1:49785
host=(--bind "$addr" --pair-auto --trial-pipe "$dir/fifo")
case "$scenario" in scratch|virtual) ;; *) host+=(--once);; esac
client=(--connect "$addr" --forget ${VIEWER_ARGS:-}) # VIEWER_ARGS=--no-hevc: as on an Apple TV HD
duration=28
case "$scenario" in
  mixed|idle|pages|mirror|inner|display|tvos)
    host+=(--relay-test --pages --view-only --video-hz "${HZ:-30}")
    client+=(--relay-test)
    timing=()
    if [[ $EMULATE == 1 ]]; then
      read -r epoch wall < <(python3 -c 'import time; print(time.monotonic()+7, round((time.time()+7)*1000))')
      case "$profile" in
        wifi-congested|derp-to-direct|handoff|handover|path-change) timing=(--epoch-ms "$wall");;
      esac
    fi
    target/release/examples/relay "$profile" "$seed" "${timing[@]+"${timing[@]}"}" >"$dir/relay.log" 2>&1 &
    relay=$!
    for i in {1..50}; do
      if grep -q '^Ready ' "$dir/relay.log"; then break; fi
      if ! kill -0 "$relay" 2>/dev/null; then cat "$dir/relay.log"; exit 1; fi
      sleep 0.1
    done
    grep -q "^Ready $profile $seed$" "$dir/relay.log" || { cat "$dir/relay.log"; exit 1; }
    printf '%s %s\n' "$profile" "$seed" >"$dir/replay"
    case "$scenario" in
      mixed|idle)
        touch "$dir/source.raw" "$dir/source.bgra"
        if [[ $scenario == idle ]]; then touch "$dir/idle-minute"; fi
        if [[ ${BUSY:-0} == 1 ]]; then touch "$dir/busy"; host+=(--busy); fi
        echo "$epoch" >"$dir/epoch"
        if [[ ${BUSY:-0} == 1 ]]; then
          python3 clients/apple/emulation/compete.py "$dir" >"$dir/compile.log" 2>&1 &
          build_pid=$!
        fi
        if [[ ${DESKTOP_SOURCE:-0} == 1 ]]; then touch "$dir/retina-desktop"; host+=(--retina-desktop); fi
        host+=(--window-only --epoch "$epoch" "--$scenario-minute")
        client+=(--display-test --disconnect-after 67 --epoch "$epoch" "--$scenario-minute");;
      tvos)
        host+=(--window-only --rumble-test)
        client+=(--game-hz 60 --pad-test --pair-screen);;
      pages) host+=(--record "$dir/trace");;
      inner) client+=(--inner-test);;
      display) host+=(--display main); client+=(--display-test);;
      mirror)
        host+=(--desktop main --mirror-test)
        client+=(--mirror-test)
        duration=47
        if [[ ${QUALITY:-0} == 1 ]]; then
          host+=(--quality "$dir/source.bin")
          client+=(--quality quality.bin)
        fi;;
    esac;;
  scratch|selection)
    host+=(--scratch --allow-input --verify-input)
    client+=(--burst-test)
    if [[ $scenario == scratch ]]; then
      host+=(--long-test); client+=(--keyboard-test --rotate-after 9)
    else host+=(--selection-test); fi;;
  fallback) host+=(--scratch --window-only); client+=(--desktop --burst-test);;
  typing)
    # Keyboard opened from the controls panel: what's typed reaches the host.
    host+=(--scratch --allow-input --verify-input)
    client+=(--burst-test --panel-keyboard-test); duration=10;;
  enabled|disabled)
    host+=(--pages --verify-input)
    if [[ $scenario == enabled ]]; then host+=(--allow-input); fi
    client+=(--gesture-test); duration=8;;
  virtual) host+=(--desktop virtual --view-only); client+=(--geometry-test); duration=24;;
  audio)
    cp "$AUDIO_SOURCE" "$data/source.wav"
    host+=(--audio-test "$dir")
    client+=(--audio-test);;
  *) echo "Unknown SCENARIO $scenario" >&2; exit 2;;
esac
launch "${host[@]}"
if [[ $scenario == audio ]]; then
  code=$(python3 -c 'import secrets; print(f"{secrets.randbelow(100000000):08d}")')
  timeout 10 bash -c 'printf "%s" "$1" > "$2"' _ "$code" "$dir/fifo"
else
  code=$(timeout 15 cat "$dir/fifo")
fi
[[ $code =~ ^[0-9]{8}$ ]]
if [[ $EMULATE == 1 ]]; then
  xcrun simctl io "$sim" recordVideo --display="${DISPLAY_ID:-1}" --codec=hevc "$dir/simulator.mov" >"$dir/record.log" 2>&1 &
  rec=$!
fi
xcrun simctl launch --stderr="$dir/client.log" "$sim" "$id" "${client[@]}" --code "$code"
shot(){ sleep "$1"; xcrun simctl io "$sim" screenshot "$dir/$2.png"; }
case "$scenario" in
  mixed|idle) for i in {1..78}; do sleep 1; kill -0 "$pid" 2>/dev/null || break; done; stop_video;;
  scratch) shot 2 initial; shot 3 keyboard; shot 2.3 second; shot 4 rotated;;
  selection|fallback) shot 6 "$scenario";;
  tvos) shot 2 computers; shot 3 pairing; shot 5 terminal; shot 4 scroll; shot 16 video
    for i in {1..25}; do kill -0 "$pid" 2>/dev/null || break; sleep 1; done;;
  pages) shot 3 terminal; shot 4 scroll; shot 20 final;;
  audio) for i in {1..150}; do [[ -f $data/down.f32 ]] && break; sleep .2; done;;
  *) sleep "$duration";;
esac
xcrun simctl terminate "$sim" "$id" 2>/dev/null || true
if [[ $scenario != virtual && $scenario != scratch && $scenario != typing ]]; then
  for i in {1..80}; do kill -0 "$pid" 2>/dev/null || break; sleep .1; done
  if kill -0 "$pid" 2>/dev/null; then echo 'Session failed to close' >&2; exit 1; fi
fi
log="$dir/host.out"
if [[ $EMULATE == 0 ]]; then
  cat "$dir/host.out" "$dir/host.err" >"$dir/host.log"
  log="$dir/host.log"
fi
case "$scenario" in
  tvos)
    grep -q 'trackpad focus, drag and release' "$dir/client.log"
    grep -q 'down .*delivered=[1-9]' "$dir/relay.log"
    # The host writes these two into its own log.
    grep -aq 'display refresh 60 Hz' "$dir/laminar.log"
    grep -aq '^pad,' "$dir/laminar.log"
    grep -q '^rumble,0,128,60' "$dir/client.log";;
  audio) cp "$data/epoch.txt" "$data/down.f32" "$dir/"; exit;;
  enabled) grep -q 'Page received .*click.*wheel' "$log"; grep -q 'Window input 22 0 8' "$log";;
  typing)
    # The host must receive all 23 characters. The scratch window only
    # gets them when it has keyboard focus, so we just report that count.
    sent=$(grep -c '^typed,4' "$dir/client.log" || true)
    got=$(grep -c '^Key received' "$log" || true)
    typed=$(grep -c '^Caret' "$log" || true)
    echo "typing: the app sent $sent of 23 characters, the host received $got, $typed reached the scratch window"
    test "$sent" -eq 23 && test "$got" -eq 23;;
  disabled) grep -q 'Page received Optional()' "$log"; if grep -q '^input,' "$log"; then exit 1; fi;;
  virtual)
    test "$(grep -c '^Desktop virtual' "$log")" -eq 5
    test "$(grep -c 'resume=true' "$log")" -eq 4
    test "$(awk '/^Desktop virtual/{print $3}' "$log" | sort -u | wc -l)" -eq 1
    if grep -q '^dispatch,' "$log"; then exit 1; fi;;
  mirror) if [[ ${QUALITY:-0} == 1 ]]; then cp "$data/quality.bin" "$dir/client.bin"; fi;;
esac
cp "$data/frames.csv" "$dir/frames.csv"
if [[ $EMULATE == 1 ]]; then cp -c "$data/composite.bgra" "$dir/"; fi
if [[ ${build_pid:-} ]]; then
  wait "$build_pid" || { cat "$dir/compile.log" >&2; exit 1; }
  build_pid=
fi
cleanup
trap - EXIT
if [[ $EMULATE == 1 ]]; then
  if [[ ${SCORE:-1} == 1 ]]; then
    target/score-env/bin/python clients/apple/emulation/score.py "$dir"
    # About 16 GB a run, and only the scorer reads them.
    if [[ ${KEEP:-0} != 1 ]]; then rm -f "$dir/source.bgra" "$dir/composite.bgra"; fi
  fi
else
  target/release/laminar-live "$dir/frames.csv" "$log" | tee "$dir/live.txt"
fi
