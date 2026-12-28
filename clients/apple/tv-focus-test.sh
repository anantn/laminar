#!/bin/bash
# Run against an already booted Apple TV and the existing FIXTURE=1 viewer.
set -euo pipefail
cd "$(dirname "$0")/../.."
device=${1:?usage: tv-focus-test.sh DEVICE_UDID [preview ...]}
shift
if [[ $# == 0 ]]; then
  set -- steam-home steam-more home-0-0 home-0-1 home-0-4 home-1-0 home-1-4 home-2-3 home-3-0 home-4-7 \
    forgotten busy not-asked denied controllers ask ask-ssh ask-failed scan typing more choices
  # Those two need the invented sessions, which only some checkouts have.
  [[ ! -f tools/sheet/history.py ]] || set -- "$@" sessions session
fi
for name in "$@"; do
  case "$name" in
    steam-home|steam-more|home-[0-7]-[0-7]|forgotten|busy|not-asked|denied|controllers|ask|ask-ssh|ask-failed|scan|sessions|session|typing|more|choices) ;;
    *) echo "Unknown preview: $name" >&2; exit 2;;
  esac
done
app=$PWD/target/emulation/Laminar.app
[[ -x $app/Laminar ]] || { echo "Missing $app" >&2; exit 1; }
plutil -extract LaminarEmulation raw "$app/Info.plist" >/dev/null || { echo "Expected FIXTURE=1" >&2; exit 1; }
[[ $device =~ ^[[:xdigit:]]{8}-[[:xdigit:]]{4}-[[:xdigit:]]{4}-[[:xdigit:]]{4}-[[:xdigit:]]{12}$ ]] || exit 2
# getenv fails on a shut down device. Don't let xcodebuild boot one.
[[ $(xcrun simctl getenv "$device" SIMULATOR_MODEL_IDENTIFIER) == AppleTV* ]] || {
  echo "Expected a booted Apple TV: $device" >&2; exit 1
}
clients/apple/quiet-sim.sh "$device"

dev=$(xcrun --sdk appletvsimulator --show-sdk-platform-path)/Developer
out=$(mktemp -d "$PWD/target/tv-focus.XXXXXX")
runner=$out/Focus-Runner.app
bundle=$runner/PlugIns/Focus.xctest
ditto "$dev/Library/Xcode/Agents/XCTRunner.app" "$runner"
mkdir -p "$bundle"
xcrun --sdk appletvsimulator swiftc -parse-as-library -emit-executable -Xlinker -bundle \
  -sdk "$(xcrun --sdk appletvsimulator --show-sdk-path)" -target arm64-apple-tvos26.0-simulator \
  -module-cache-path "$PWD/target/swift-cache" -module-name Focus -F "$dev/Library/Frameworks" \
  -I "$dev/usr/lib" -L "$dev/usr/lib" clients/apple/TVFocusTests.swift -o "$bundle/Focus"
python3 - "$runner" "$app" "$dev" "$*" <<'PY'
from pathlib import Path
import plistlib, sys

runner, app, dev, previews = sys.argv[1:]
info = Path(runner, 'Info.plist')
host = 'in.kix.laminar.focus.xctrunner'
p = plistlib.loads(info.read_bytes())
p.update(CFBundleIdentifier=host, CFBundleExecutable='XCTRunner', CFBundleName='Focus-Runner')
info.write_bytes(plistlib.dumps(p))
test = dict(CFBundleIdentifier='in.kix.laminar.focus', CFBundleExecutable='Focus',
            CFBundleName='Focus', CFBundlePackageType='BNDL', CFBundleVersion='1')
Path(runner, 'PlugIns/Focus.xctest/Info.plist').write_bytes(plistlib.dumps(test))
target = dict(BlueprintName='Focus', IsUITestBundle=True, TestHostPath=runner,
              TestHostBundleIdentifier=host, TestBundlePath='__TESTHOST__/PlugIns/Focus.xctest',
              UITargetAppPath=app, DependentProductPaths=[app, runner],
              EnvironmentVariables=dict(PREVIEWS=previews),
              TestingEnvironmentVariables=dict(DYLD_LIBRARY_PATH=f'{dev}/usr/lib',
                  DYLD_FRAMEWORK_PATH=f'{dev}/Library/Frameworks:{dev}/Library/PrivateFrameworks'))
run = dict(__xctestrun_metadata__=dict(FormatVersion=2),
           TestConfigurations=[dict(Name='Focus', IsEnabled=True, TestTargets=[target])])
Path(runner).with_suffix('.xctestrun').write_bytes(plistlib.dumps(run))
PY
codesign --force --sign - "$bundle"
codesign --force --sign - "$runner"

# The same six invented sessions as the screen sheet, in their own directory.
if [[ " $* " == *" sessions "* || " $* " == *" session "* ]]; then
  id=$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")
  xcrun simctl install "$device" "$app"
  box=$(xcrun simctl get_app_container "$device" "$id" data)
  peer=$(python3 -c 'import hashlib; print(int.from_bytes(hashlib.sha256(b"laminar history demo").digest()[:8], "big"))')
  python3 tools/sheet/history.py "$peer" "$box/Library/Caches/$id/focus"
fi
xcodebuild test-without-building -xctestrun "$out/Focus-Runner.xctestrun" \
  -destination "platform=tvOS Simulator,id=$device" -parallel-testing-enabled NO \
  -resultBundlePath "$out/Focus.xcresult"
