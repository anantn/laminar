#!/bin/bash
# The Apple apps as other people get them. It builds, signs and checks. Nothing leaves this Mac without SEND=1.
#   clients/apple/release.sh mac    out/apple/Laminar-VERSION.dmg, signed with Developer ID. SEND=1 has Apple notarize it.
#   clients/apple/release.sh ios    out/apple/ios.xcarchive, for iPhone and iPad. SEND=1 uploads it to TestFlight.
#   clients/apple/release.sh tvos   the same for Apple TV
# SEND=1 needs a key from App Store Connect (Users and Access, Integrations): NOTARY=NAME after
# `xcrun notarytool store-credentials NAME` for the Mac, and ASC_KEY=file.p8 ASC_KEY_ID=… ASC_ISSUER=… for the others.
# IDENTITY="Apple Development" tries the Mac app's stricter rules without a Developer ID.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$PWD/out/apple
export APP_ID=com.dreambard.laminar # A build without it is in.kix.laminar.live, and another name would lose its pairings.
mkdir -p "$out"
team() { codesign -dv "$1" 2>&1 | sed -n 's/^TeamIdentifier=//p'; }
case ${1:-} in
mac)
  : "${IDENTITY:=Developer ID Application}"
  export IDENTITY
  bash clients/web/build.sh # The page for browsers, which the Mac shows to others.
  UPDATES=1 IOS_OUT=$out/build bash clients/apple/apple.sh macos # Sparkle, once tools/updates/public.key is there.
  app=$out/build/macosx/Laminar.app
  host="$app/Contents/Library/Sharing/Laminar Host.app"
  team=$(team "$app")
  cp LICENSE "$app/Contents/Resources/LICENSE.txt"
  python3 tools/notices.py "$app/Contents/Resources/THIRD-PARTY.txt" aarch64-apple-darwin
  # From the inside out. macOS keeps a permission for the team's app, not for one certificate of it.
  seal() { # PATH IDENTIFIER [ENTITLEMENTS]
    codesign --force --options runtime --timestamp --sign "$IDENTITY" --identifier "$2" ${3:+--entitlements "$3"} \
      -r="designated => identifier \"$2\" and anchor apple generic and certificate leaf[subject.OU] = \"$team\"" "$1"
  }
  for f in "$host"/Contents/Frameworks/*.dylib "$app"/Contents/Frameworks/Sparkle.framework/Versions/B/{Autoupdate,Updater.app,}; do
    [[ ! -e $f ]] || codesign --force --options runtime --timestamp --sign "$IDENTITY" "$f"
  done
  seal "$host/Contents/Resources/LaminarMic.driver" in.kix.laminar.mic
  login="$host/Contents/Helpers/Laminar Login.bundle"
  seal "$login/Contents/MacOS/laminar-door" "$APP_ID.host.door"
  seal "$login" "$APP_ID.host"
  seal "$host" "$APP_ID.host"
  seal "$app" "$APP_ID" clients/apple/Mac.entitlements
  codesign --verify --strict --deep "$app"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  ditto "$app" "$work/Laminar.app"
  ln -s /Applications "$work/Applications"
  dmg=$out/Laminar-$(bash tools/version.sh).dmg
  rm -f "$out"/Laminar*.dmg
  # Written once open, for the window that shows where the app goes (dmg.swift), then packed. In a plain folder,
  # since Finder's notes on the disk keep where it was made.
  plain=/tmp/laminar-dmg
  mkdir "$plain" "$plain/disk"
  hdiutil create -quiet -volname Laminar -srcfolder "$work" -fs HFS+ -format UDRW "$plain/window.dmg"
  hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$plain/disk" "$plain/window.dmg"
  swift clients/apple/dmg.swift "$plain/disk" || { hdiutil detach -quiet "$plain/disk"; rm -rf "$plain"; exit 1; }
  rm -rf "$plain/disk/.fseventsd" "$plain/disk/.Trashes"
  hdiutil detach -quiet "$plain/disk" || { sleep 3; hdiutil detach -quiet -force "$plain/disk"; }
  hdiutil convert -quiet "$plain/window.dmg" -format ULMO -o "$dmg"
  rm -r "$plain"
  codesign --force --timestamp --sign "$IDENTITY" "$dmg"
  if [[ ${SEND:-} == 1 ]]; then
    xcrun notarytool submit "$dmg" --keychain-profile "${NOTARY:?}" --wait
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature "$dmg"
  fi
  ls -la "$dmg" ;;
ios | tvos)
  # An archive as Xcode makes it. Xcode signs it for TestFlight when it exports.
  sdk=iphoneos platform=iPhoneOS profile=${PROFILE:?a development profile of your team}
  if [[ $1 == tvos ]]; then sdk=appletvos platform=AppleTVOS; fi
  DEVICE_ONLY=1 TVOS_PROFILE=$profile PROFILE=$profile IOS_OUT=$out/build bash clients/apple/apple.sh "$1"
  archive=$out/$1.xcarchive
  rm -rf "$archive"
  mkdir -p "$archive/Products/Applications"
  app=$archive/Products/Applications/Laminar.app
  ditto "$out/build/$sdk/Laminar.app" "$app"
  cp clients/apple/PrivacyInfo.xcprivacy "$app/"
  cp LICENSE "$app/LICENSE.txt"
  python3 tools/notices.py "$app/THIRD-PARTY.txt" "aarch64-apple-$1"
  # A development profile brings its own app's name and rights. TestFlight gets this app's name and only what it
  # uses, and Xcode adds the right profile when it exports.
  info=$app/Info.plist rights=$out/build/$1.entitlements team=$(team "$app")
  plutil -replace CFBundleIdentifier -string "$APP_ID" "$info"
  plutil -create xml1 "$rights"
  /usr/libexec/PlistBuddy -c "Add :application-identifier string $team.$APP_ID" -c "Add :com.apple.developer.team-identifier string $team" \
    -c "Add :get-task-allow bool true" -c "Add :keychain-access-groups array" -c "Add :keychain-access-groups:0 string $team.$APP_ID" "$rights"
  rm -f "$app/embedded.mobileprovision"
  version=$(xcrun --sdk $sdk --show-sdk-version) build=$(xcrun --sdk $sdk --show-sdk-build-version)
  # What Xcode writes into every app, and the App Store asks for.
  plutil -replace CFBundleSupportedPlatforms -json "[\"$platform\"]" "$info"
  plutil -replace UIRequiredDeviceCapabilities -json '["arm64"]' "$info"
  set -- DTPlatformName $sdk DTPlatformVersion "$version" DTPlatformBuild "$build" DTSDKName "$sdk$version" DTSDKBuild "$build" \
    DTXcode "$(xcodebuild -version | awk 'NR==1{split($2,a,"."); printf "%02d%d%d", a[1], a[2], a[3]}')" \
    DTXcodeBuild "$(xcodebuild -version | awk 'NR==2{print $3}')" DTCompiler com.apple.compilers.llvm.clang.1_0 \
    BuildMachineOSBuild "$(sw_vers -buildVersion)" CFBundleDevelopmentRegion en
  while [[ $# -gt 0 ]]; do plutil -replace "$1" -string "$2" "$info"; shift 2; done
  codesign --force --sign "${IDENTITY:-Apple Development}" --entitlements "$rights" "$app"
  plutil -create xml1 "$archive/Info.plist"
  plutil -insert ApplicationProperties -json "{\"ApplicationPath\":\"Applications/Laminar.app\",\"Architectures\":[\"arm64\"],\"CFBundleIdentifier\":\"$APP_ID\",\"CFBundleShortVersionString\":\"$(plutil -extract CFBundleShortVersionString raw "$info")\",\"CFBundleVersion\":\"$(plutil -extract CFBundleVersion raw "$info")\",\"SigningIdentity\":\"Apple Development\",\"Team\":\"$team\"}" "$archive/Info.plist"
  plutil -insert ArchiveVersion -integer 2 "$archive/Info.plist"
  plutil -insert CreationDate -date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$archive/Info.plist"
  plutil -insert Name -string Laminar "$archive/Info.plist"
  plutil -insert SchemeName -string Laminar "$archive/Info.plist"
  echo "$archive"
  if [[ ${SEND:-} == 1 ]]; then
    plutil -create xml1 "$out/export.plist"
    plutil -insert method -string app-store-connect "$out/export.plist"
    plutil -insert destination -string upload "$out/export.plist"
    plutil -insert teamID -string "$team" "$out/export.plist"
    xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$out/export.plist" -exportPath "$out/export" \
      -allowProvisioningUpdates -authenticationKeyPath "${ASC_KEY:?}" -authenticationKeyID "${ASC_KEY_ID:?}" -authenticationKeyIssuerID "${ASC_ISSUER:?}"
  fi ;;
*) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
