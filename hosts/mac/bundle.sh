#!/bin/bash
# Build "Laminar Host.app" at a fixed path, signed with a stable identity, so
# Screen Recording and Accessibility grants survive rebuilds. People see it as
# "Laminar": macOS shows the name in InfoPlist.strings, and only because
# CFBundleDisplayName is the file's name. Path and signature stay as they are.
set -eu
cd "$(dirname "$0")/../.."
: "${IDENTITY:=Apple Development}"
id=${APP_ID:-in.kix.laminar}.host # clients/apple/release.sh names the app that other people get.
if [[ ${FIXTURE:-} == 1 ]]; then
  DEST="$PWD/target/emulation/Trial.app"
elif [[ -z ${DEST:-} ]]; then
  echo 'Say where: DEST=/path/Name.app hosts/mac/bundle.sh, or FIXTURE=1 for the trial host' >&2
  exit 2
fi
IDENTITY="$IDENTITY" bash hosts/mac/host.sh
mkdir -p "$(dirname "$DEST")"
work=$(mktemp -d "$(dirname "$DEST")/bundle.XXXXXX")
stage="$work/Laminar Host.app"
mkdir -p "$stage/Contents/MacOS" "$stage/Contents/Resources/workloads" "$stage/Contents/Resources/en.lproj"
echo '"CFBundleDisplayName" = "Laminar"; "CFBundleName" = "Laminar";' > "$stage/Contents/Resources/en.lproj/InfoPlist.strings"
cp core/apple/Laminar.icns hosts/mac/mono-glyph.png "$stage/Contents/Resources/"
cp core/audio/hal/install.sh "$stage/Contents/Resources/install-mic.sh"
ditto target/release/LaminarMic.driver "$stage/Contents/Resources/LaminarMic.driver"
IDENTITY="$IDENTITY" bash hosts/mac/login/build.sh "$stage/Contents/Helpers/Laminar Login.bundle"
cp target/release/laminar-host "$stage/Contents/MacOS/laminar-host"
tools/strip.sh "$stage/Contents/MacOS/laminar-host"
# Speech recognition for dictation, signed like the rest of the app.
tools/speech.sh mac "$work/speech"
if [[ -d "$work/speech" ]]; then
  mkdir "$stage/Contents/Frameworks"
  mv "$work"/speech/*.dylib "$stage/Contents/Frameworks/"
  mv "$work/speech/licenses" "$stage/Contents/Resources/speech-licenses"
  rm -r "$work/speech"
  codesign -f -s "$IDENTITY" "$stage"/Contents/Frameworks/*.dylib
fi
if [[ ${FIXTURE:-} == 1 ]]; then
  [[ -e tests/scenes/media/reel.mjpeg ]] || tests/scenes/generate-media.sh
  cp -RH tests/scenes/pages tests/scenes/media "$stage/Contents/Resources/workloads/"
  # A link that leaves the bundle breaks its seal.
  find "$stage/Contents/Resources/workloads" -type l -delete
fi
cat > "$stage/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>NSLocalNetworkUsageDescription</key><string>Lets your devices find this Mac.</string>
<key>NSBonjourServices</key><array><string>_laminar._tcp</string></array>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleIconFile</key><string>Laminar.icns</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleName</key><string>Laminar</string>
<key>CFBundleDisplayName</key><string>Laminar Host</string>
<key>LSHasLocalizedDisplayName</key><true/>
<key>CFBundleExecutable</key><string>laminar-host</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$(bash tools/version.sh)</string>
<key>CFBundleVersion</key><string>1</string>
<key>LaminarBuild</key><string>$(git rev-parse --short HEAD 2>/dev/null || echo 1)</string>
<key>LSMinimumSystemVersion</key><string>26.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
bash clients/apple/minimum.sh "$stage"
codesign -f -s "$IDENTITY" --identifier "$id" "$stage"
# Replace contents in place so the path stays the same.
rm -rf "$DEST"
mv "$stage" "$DEST"
rmdir "$work"
codesign -v "$DEST"
codesign -d -r- "$DEST" 2>&1 | grep designated
