#!/bin/bash
# What a fresh GitHub computer still needs to build the programs that size.py weighs:
#   tests/perf/tools.sh WHAT[,WHAT...]
# It installs packages and is only meant for such a computer.
set -euo pipefail
apt() { sudo apt-get update -q && sudo apt-get install -qy --no-install-recommends "$@"; }
say() { echo "$1" >>"$GITHUB_ENV"; }
# One name for all that need the same.
for what in $(tr , '\n' <<<"${1:?}" | sed -E 's/^(mac|iphone|tv)$/apple/; s/^windows-(host|viewer)$/windows/; s/^linux-(host|viewer)$/linux/; s/^web-server$/web/' | sort -u); do
case $what in
  apple)
    xcode=/Applications/Xcode_27.3.app
    [ -d $xcode ] || xcode=$(ls -d /Applications/Xcode_27*.app | sort -V | tail -1)
    sudo xcode-select -s "$xcode"
    rustup target add aarch64-apple-ios aarch64-apple-ios-sim
    rustup component add rust-src;;
  windows)
    apt nasm ninja-build
    rustup target add x86_64-pc-windows-gnu
    name=llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64
    curl --retry 5 -fLsS "https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/$name.tar.xz" -o "$RUNNER_TEMP/mingw.tar.xz"
    echo "7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be  $RUNNER_TEMP/mingw.tar.xz" | sha256sum -c -
    tar -xJf "$RUNNER_TEMP/mingw.tar.xz" -C "$RUNNER_TEMP"
    echo "$RUNNER_TEMP/$name/bin" >>"$GITHUB_PATH";;
  windows-app) dotnet --list-sdks;;
  linux)
    apt libx11-dev libxext-dev libxtst-dev libxfixes-dev libpulse-dev libva-dev \
      libsdl3-dev libavcodec-dev libavutil-dev libswscale-dev \
      libxcb-present-dev libx11-xcb-dev libdrm-dev libegl-dev libgl-dev libffmpeg-nvenc-dev;;
  deck) mkdir -p ~/.cache/laminar-deck;;
  web)
    rustup target add wasm32-wasip1
    say "AR_wasm32_wasip1=$(ls /usr/bin/llvm-ar* | tail -1)"
    say "CFLAGS_wasm32_wasip1=-nostdlibinc";;
  android)
    rustup target add aarch64-linux-android
    # Two names for the same: our script reads the first, Opus the second.
    say "ANDROID_NDK_ROOT=$ANDROID_NDK_LATEST_HOME"
    say "ANDROID_NDK_HOME=$ANDROID_NDK_LATEST_HOME"
    say "JAVA_HOME=$JAVA_HOME_21_X64";;
  *) echo "unknown: $what" >&2; exit 2;;
esac
done
