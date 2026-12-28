#!/bin/bash
# Build the two programs together. Only the signed inner bundle goes into the host.
# It has the host's id, because then what the host was allowed counts for it. So it must
# not be an .app: macOS would list it as one and open it in place of the host.
set -euo pipefail
cd "$(dirname "$0")/../../.."
export MACOSX_DEPLOYMENT_TARGET=26.0
: "${IDENTITY:=Apple Development}"
id=${APP_ID:-in.kix.laminar}.host
dest=${1:-"$PWD/target/release/Laminar Login.bundle"}
[[ $(basename "$dest") == "Laminar Login.bundle" ]] || exit 2
version=$(sed -n 's/^pub const VERSION: i32 = \([0-9]*\);/\1/p' hosts/mac/login/src/files.rs)
[[ -n $version ]]
cargo build --locked --release -p laminar-login -p laminar-keeper --lib --bin laminar-door
mkdir -p "$(dirname "$dest")"
work=$(mktemp -d "$(dirname "$dest")/login.XXXXXX")
trap 'rm -rf "$work"' EXIT
stage="$work/Laminar Login.bundle"
bin="$stage/Contents/MacOS"
mkdir -p "$bin" "$stage/Contents/Resources"
cp core/apple/Laminar.icns "$stage/Contents/Resources/"
cp target/release/laminar-door "$bin/"
xcrun swiftc -target arm64-apple-macos26.0 -O -wmo -parse-as-library -module-cache-path target/swift-cache \
  -import-objc-header hosts/mac/login/login.h hosts/mac/login/{Login,Screen,Input}.swift target/release/liblaminar_login.a -o "$bin/laminar-login"
cat > "$stage/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleName</key><string>Laminar</string>
<key>CFBundleIconFile</key><string>Laminar.icns</string>
<key>CFBundleExecutable</key><string>laminar-login</string>
<key>CFBundlePackageType</key><string>BNDL</string>
<key>CFBundleShortVersionString</key><string>$(bash tools/version.sh)</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LaminarLoginVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>26.0</string>
<key>LSUIElement</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Let your devices find this Mac before anyone signs in.</string>
</dict></plist>
PLIST
bash clients/apple/minimum.sh "$stage"
codesign -f -s "$IDENTITY" --identifier "$id.door" "$bin/laminar-door"
codesign -f -s "$IDENTITY" --identifier "$id" "$stage"
codesign --verify --strict --deep "$stage"
if [[ -e $dest ]]; then mv "$dest" "$work/old.app"; fi
mv "$stage" "$dest"
