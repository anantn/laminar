#!/bin/bash
# Whether the Mac app keeps full screen for a computer: FullScreenTests.swift.
#   full-screen-test.sh          builds target/full-screen/Trial.app
#   target/full-screen/run.sh    in a virtual Mac, about two minutes: it takes the whole screen
#   KIND=space target/full-screen/run.sh all quit term displays changes key keys kinds
#   target/full-screen/run.sh jump     over the whole display in one step
#   target/full-screen/run.sh kinds    switch both ways, starting on the whole display
set -euo pipefail
cd "$(dirname "$0")/../.."
app=target/full-screen/Trial.app; rm -rf "$app"; mkdir -p "$app/Contents/MacOS" target/swift-cache
export MACOSX_DEPLOYMENT_TARGET=27.0
lib=${LIVE_LIB:-target/aarch64-apple-darwin/release/liblaminar_live.a}
[[ -n ${LIVE_LIB:-} ]] || cargo build --lib --release -p laminar-live --target aarch64-apple-darwin
a=clients/apple c=core/apple
xcrun swiftc -D UI_TEST -D FULL_SCREEN_TEST -D VIEWER -parse-as-library -module-cache-path target/swift-cache \
  -target arm64-apple-macos27.0 -import-objc-header core/live/include/Live.h -suppress-warnings \
  $c/{Session,Look,Say,FlowShape}.swift $a/{Computers,Pairing,Share,Guide,Client,Layout,DualSense,Surface,ClientAudio,Viewport,MacInput,Locked,Controls,OwnBar,Ring,BarIcon,History,Flight,Dictation,FullScreenTests}.swift \
  "$lib" -o "$app/Contents/MacOS/Trial"
p=$app/Contents/Info.plist; plutil -create xml1 "$p"
for k in Executable:Trial Identifier:in.kix.laminar.full-screen-test Name:Trial PackageType:APPL ShortVersionString:1.0; do plutil -insert "CFBundle${k%%:*}" -string "${k#*:}" "$p"; done
plutil -insert NSHighResolutionCapable -bool true "$p"
codesign -f -s - "$app" 2>/dev/null
cat > "$app/../run.sh" <<'R'
#!/bin/bash
# run.sh [PART...]: exit 0 when all passed. Never on a real Mac.
# KIND=space ./run.sh all quit term displays changes key keys kinds   use macOS's own full screen
# ./run.sh kinds   change the setting and back, also twice quickly, starting on the whole display
# STRIP=32 run.sh all quit term displays changes: as on a display with a camera at the top.
# At each line "press 48 cmd" the virtual Mac needs that key from outside (tools/macvm: key 48 cmd). At
# "shot NAME" there are 3 s to put the mouse at an edge (move 800 0) and take its picture (shot FILE).
[ "$(sysctl -n kern.hv_vmm_present)" = 1 ] || { echo "only in a virtual Mac"; exit 2; }
cd "$(dirname "$0")"; bad=0
part() { : > "$1.log"; open -n -W --stdout "$PWD/$1.log" --env PART="$1" ${KIND:+--env KIND="$KIND"} ${STRIP:+--env STRIP="$STRIP"} ${SHOTS:+--env SHOTS="$SHOTS"} Trial.app; sed "s/^/$1 /" "$1.log"; }
for p in ${*:-all quit term}; do
  part $p
  if [ $p = quit ] || [ $p = term ]; then
    grep -q quits $p.log && ! grep -q FAILED $p.log || bad=1
    part start
  fi
  grep -q "ALL PASSED" $([ $p = quit ] || [ $p = term ] && echo start.log || echo $p.log) || bad=1
done
exit $bad
R
chmod +x "$app/../run.sh"; echo "$app"
