#!/bin/bash
# One viewer. tvOS needs rustup component add rust-src (no prebuilt std).
set -euo pipefail
minimum=26.0
export IPHONEOS_DEPLOYMENT_TARGET=$minimum TVOS_DEPLOYMENT_TARGET=$minimum
out=${IOS_OUT:-target/live}
# clients/apple/check.sh only asks whether the Swift files compile.
if [[ ${CHECK:-} == 1 ]]; then
  export SIM_ONLY=1
  cargo() { :; }
fi
case ${1:-ios} in
  ios)
    sdks=(iphonesimulator)
    if [[ ${DEVICE_ONLY:-0} == 1 ]]; then
      sdks=(iphoneos)
      cargo build --locked --lib --release -p laminar-live --target aarch64-apple-ios
      SIM_ONLY=1
    else
      cargo build --locked --lib --release -p laminar-live --target aarch64-apple-ios-sim
    fi
    if [[ ${SIM_ONLY:-0} != 1 ]]; then
      sdks+=(iphoneos)
      cargo build --locked --lib --release -p laminar-live --target aarch64-apple-ios
      xc=$out/Laminar.xcframework
      if [[ -d $xc ]]; then mv "$xc" "$(mktemp -d "$out/previous.XXXXXX")/"; fi
      mkdir -p "$out"
      xcodebuild -create-xcframework \
        -library target/aarch64-apple-ios/release/liblaminar_live.a -headers core/live/include \
        -library target/aarch64-apple-ios-sim/release/liblaminar_live.a -headers core/live/include \
        -output "$xc"
    fi;;
  tvos)
    sdks=(appletvsimulator)
    PROFILE=${TVOS_PROFILE:-}
    if [[ -n $PROFILE && ${SIM_ONLY:-0} != 1 ]]; then
      security cms -D -i "$PROFILE" | plutil -extract Platform json -o - - | grep -qi '"tvOS"'
      sdks+=(appletvos)
      if [[ ${DEVICE_ONLY:-0} == 1 ]]; then sdks=(appletvos); fi
    fi;;
  macos)
    export MACOSX_DEPLOYMENT_TARGET=$minimum
    sdks=(macosx)
    cargo build --locked --lib --release -p laminar-live --target aarch64-apple-darwin;;
  *) exit 2;;
esac
# For the device: some code is left out in the simulator. The test app is for the simulator.
test=()
if [[ ${CHECK:-} == 1 && ${FIXTURE:-} == 1 ]]; then
  test=(-D FIXTURE)
  # Only the iPhone's test app also replays input (EMULATE=1 in emulate.sh).
  if [[ ${1:-ios} == ios ]]; then test+=(-D EMULATE clients/apple/emulation/Driver.swift tools/win6/Replay.swift); fi
elif [[ ${CHECK:-} == 1 ]]; then sdks=("${sdks[@]/simulator/os}"); fi
for sdk in "${sdks[@]}"; do
  files=(core/apple/Session.swift clients/apple/Computers.swift clients/apple/Pairing.swift clients/apple/Share.swift clients/apple/Guide.swift clients/apple/Client.swift clients/apple/DualSense.swift clients/apple/Surface.swift clients/apple/ClientAudio.swift clients/apple/Viewport.swift clients/apple/Layout.swift core/apple/Look.swift core/apple/Say.swift core/apple/FlowShape.swift)
  dir=target
  app=$out/$sdk/Laminar.app
  suffix=
  sim=
  if [[ $sdk == *simulator ]]; then
    suffix=-simulator
    sim=-sim
    # Keep the simulator fixture's installed source path and identity fixed.
    if [[ ${FIXTURE:-0} == 1 ]]; then
      app=target/live/iphonesimulator/Laminar.app
      if [[ $sdk == appletvsimulator ]]; then app=target/emulation/Laminar.app; fi
    fi
  fi
  bundle=$app
  case $sdk in
    iphone*)
      os=ios
      dir+=/aarch64-apple-ios$sim
      files+=(clients/apple/Scan.swift clients/apple/Locked.swift clients/apple/Gestures.swift clients/apple/TouchInput.swift clients/apple/Controls.swift clients/apple/OwnBar.swift clients/apple/Ring.swift clients/apple/BarIcon.swift clients/apple/History.swift clients/apple/Flight.swift clients/apple/Dictation.swift);;
    appletv*)
      os=tvos
      dir+=/aarch64-apple-tvos$sim
      files+=(clients/apple/Locked.swift clients/apple/OwnBar.swift clients/apple/Ring.swift clients/apple/BarIcon.swift clients/apple/RemotePad.swift clients/apple/Remote.swift clients/apple/TV.swift clients/apple/TVPairing.swift clients/apple/History.swift clients/apple/TVHistory.swift clients/apple/TVControllers.swift clients/apple/SteamPad.swift clients/apple/SteamMenu.swift)
      RUSTC_BOOTSTRAP=1 cargo build --locked --lib --release -p laminar-live \
        -Zbuild-std=std,panic_abort --target aarch64-apple-tvos$sim;;
    macosx)
      os=macos
      dir+=/aarch64-apple-darwin
      files+=(clients/apple/Updates.swift clients/apple/MacInput.swift clients/apple/Locked.swift clients/apple/Controls.swift clients/apple/OwnBar.swift clients/apple/Ring.swift clients/apple/BarIcon.swift clients/apple/History.swift clients/apple/Flight.swift clients/apple/Dictation.swift)
      bundle=$app/Contents;;
  esac
  if [[ ${CHECK:-} == 1 ]]; then
    if [[ $os == macos && ${UPDATES:-} == 1 ]]; then test+=(-D UPDATES -F "$(bash tools/updates/fetch.sh sparkle)"); fi
    xcrun --sdk "$sdk" swiftc -wmo -typecheck -D VIEWER -sdk "$(xcrun --sdk "$sdk" --show-sdk-path)" -target "arm64-apple-${os}$minimum$suffix" \
      -module-cache-path target/swift-cache -parse-as-library -import-objc-header core/live/include/Live.h "${files[@]}" ${test[@]+"${test[@]}"}
    continue
  fi
  mkdir -p "$bundle" "$out"
  exe=$bundle/Laminar
  info=$bundle/Info.plist
  cp clients/apple/Info.plist "$info"
  plutil -replace CFBundleShortVersionString -string "$(bash tools/version.sh)" "$info"
  if [[ -n ${APP_ID:-} ]]; then plutil -replace CFBundleIdentifier -string "$APP_ID" "$info"; fi
  plutil -insert LaminarBuild -string "$(git rev-parse --short HEAD || echo 1)" "$info"
  # The commit's time in minutes, so devicectl's app list tells one install from the next without opening
  # the app. Every store wants it to grow, also when the history was started anew.
  plutil -replace CFBundleVersion -string "$(($(git log -1 --format=%ct 2>/dev/null || echo 60) / 60))" "$info"
  if [[ $os != ios ]]; then
    for key in NSCameraUsageDescription NSFaceIDUsageDescription LSRequiresIPhoneOS UIFileSharingEnabled LSSupportsOpeningDocumentsInPlace UISupportedInterfaceOrientations UIRequiresFullScreen UISupportedInterfaceOrientations~ipad; do
      plutil -remove "$key" "$info"
    done
    if [[ $os == macos ]]; then
      mkdir -p "$bundle/MacOS" "$bundle/Resources"
      cp core/apple/Laminar.icns "$bundle/Resources/"
      plutil -insert CFBundleIconFile -string Laminar.icns "$info"
      exe=$bundle/MacOS/Laminar
      for key in UIDeviceFamily UILaunchScreen MinimumOSVersion; do plutil -remove "$key" "$info"; done
      plutil -insert LSMinimumSystemVersion -string "$minimum" "$info"
    else
      plutil -replace UIDeviceFamily -json '[3]' "$info"
      plutil -insert GCSupportedGameControllers -json '[{"ProfileName":"ExtendedGamepad"},{"ProfileName":"MicroGamepad"}]' "$info"
      plutil -insert NSBluetoothAlwaysUsageDescription -string "Use every button, trackpad, and motion sensor on a Steam Controller paired with this Apple TV." "$info"
    fi
  fi
  if [[ $os == ios ]]; then
    xcrun actool clients/apple/Assets.xcassets --compile "$bundle" --platform "$sdk" --minimum-deployment-target "$minimum" \
      --target-device iphone --target-device ipad --app-icon AppIcon --output-partial-info-plist "$out/icons.plist" >/dev/null
    for key in CFBundleIcons CFBundleIcons~ipad; do
      plutil -replace "$key" -json "$(plutil -extract "$key" json -o - "$out/icons.plist")" "$info"
    done
  fi
  if [[ $os == tvos ]]; then
    xcrun actool clients/apple/TVAssets.xcassets --compile "$bundle" --platform "$sdk" --minimum-deployment-target "$minimum" \
      --target-device tv --app-icon "App Icon & Top Shelf Image" --output-partial-info-plist "$out/icons.plist" >/dev/null
    for key in CFBundleIcons TVTopShelfImage; do
      plutil -replace "$key" -json "$(plutil -extract "$key" json -o - "$out/icons.plist")" "$info"
    done
  fi
  flags=(-O -D VIEWER)
  if [[ -n $sim ]]; then
    if [[ ${FIXTURE:-0} == 1 ]]; then
      plutil -replace CFBundleIdentifier -string in.kix.laminar.net5 "$app/Info.plist"
      plutil -remove NSBonjourServices "$app/Info.plist"
      plutil -insert LaminarEmulation -string "${EMULATE:-0}" "$app/Info.plist"
    fi
    id=$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")
    echo "<plist version='1.0'><dict><key>application-identifier</key><string>SIMULATOR.$id</string><key>keychain-access-groups</key><array><string>SIMULATOR.$id</string></array></dict></plist>" >"$out/sim.plist"
    plutil -convert xml1 "$out/sim.plist"
    if [[ ${FIXTURE:-} == 1 ]]; then flags+=(-D FIXTURE); fi
    if [[ ${EMULATE:-} == 1 ]]; then flags+=(-D EMULATE clients/apple/emulation/Driver.swift tools/win6/Replay.swift); fi
    flags+=(-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$out/sim.plist")
  fi
  # Only a release (UPDATES=1) looks for the next one: "ADDRESS KEY" as tools/updates/from.sh prints them.
  if [[ $os == macos && ${UPDATES:-} == 1 ]] && from=$(bash tools/updates/from.sh); then
    sparkle=$(bash tools/updates/fetch.sh sparkle)/Sparkle.framework
    flags+=(-D UPDATES -F "${sparkle%/*}" -framework Sparkle -Xlinker -rpath -Xlinker @executable_path/../Frameworks)
    plutil -insert SUFeedURL -string "${from% *}" "$info"
    plutil -insert SUPublicEDKey -string "${from##* }" "$info"
    for key in SURequireSignedFeed SUVerifyUpdateBeforeExtraction; do plutil -insert "$key" -bool true "$info"; done
    mkdir -p "$bundle/Frameworks"
    ditto --arch arm64 "$sparkle" "$bundle/Frameworks/Sparkle.framework"
    cp "${sparkle%/*}/LICENSE" "$bundle/Resources/Sparkle-LICENSE.txt"
    # For apps in a sandbox, and for compiling.
    rm -rf "$bundle/Frameworks/Sparkle.framework"/{XPCServices,Headers,PrivateHeaders,Modules} "$bundle/Frameworks/Sparkle.framework"/Versions/B/{XPCServices,Headers,PrivateHeaders,Modules}
    for part in Autoupdate Updater.app ''; do codesign --force --sign "${IDENTITY:-Apple Development}" "$bundle/Frameworks/Sparkle.framework/Versions/B/$part"; done
  fi
  xcrun --sdk "$sdk" swiftc "${flags[@]-}" -sdk "$(xcrun --sdk "$sdk" --show-sdk-path)" -target "arm64-apple-${os}$minimum$suffix" \
    -module-cache-path target/swift-cache -parse-as-library -import-objc-header core/live/include/Live.h \
    "${files[@]}" "$dir/release/liblaminar_live.a" -o "$exe"
  if [[ -z $sim ]]; then tools/strip.sh "$exe"; fi
  if [[ $os != macos ]]; then bash clients/apple/minimum.sh "$app"; fi
  if [[ -n $sim ]]; then
    codesign --force --sign - "$app"
  elif [[ $os == macos ]]; then
    # The one app carries its sharing engine; Share copies it to the engine's
    # fixed path (~/Applications/Laminar Host.app). SHARE_ENGINE=0 leaves it out.
    if [[ ${SHARE_ENGINE:-1} == 1 ]]; then
      mkdir -p "$app/Contents/Library/Sharing"
      env -u IPHONEOS_DEPLOYMENT_TARGET -u TVOS_DEPLOYMENT_TARGET -u MACOSX_DEPLOYMENT_TARGET \
        DEST="$(cd "$app/Contents/Library/Sharing" && pwd)/Laminar Host.app" bash hosts/mac/bundle.sh >/dev/null
    fi
    bash clients/apple/minimum.sh "$app"
    # A stable identity keeps the keychain's access approval across updates.
    # Ad hoc signatures change with every build and re-prompt for keychain.
    codesign --force --sign "${IDENTITY:-Apple Development}" "$app"
    codesign --verify --strict "$app"
  elif [[ -n ${PROFILE:-} ]]; then
    cp "$PROFILE" "$app/embedded.mobileprovision"
    security cms -D -i "$PROFILE" >"$out/profile.plist"
    team=$(plutil -extract TeamIdentifier.0 raw "$out/profile.plist")
    # A profile for one app has that app's name, somebody else's too. One with * takes any.
    id=$(plutil -extract Entitlements.application-identifier raw "$out/profile.plist")
    id=${id#*.}
    if [[ $id == *'*' ]]; then id=$(plutil -extract CFBundleIdentifier raw "$app/Info.plist"); fi
    plutil -replace CFBundleIdentifier -string "$id" "$app/Info.plist"
    plutil -extract Entitlements xml1 -o "$out/entitlements.plist" "$out/profile.plist"
    /usr/libexec/PlistBuddy -c "Set :application-identifier $team.$id" -c "Set :keychain-access-groups:0 $team.$id" "$out/entitlements.plist"
    codesign --force --sign "${IDENTITY:-Apple Development}" --entitlements "$out/entitlements.plist" "$app"
    codesign --verify --strict "$app"
  fi
done
