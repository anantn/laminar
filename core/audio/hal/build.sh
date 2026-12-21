#!/bin/bash
# Build and test LaminarMic.driver. Nothing is installed. OUT and IDENTITY are optional.
set -euo pipefail
cd "$(dirname "$0")/../../.."
dir=${OUT:-target/release}
bundle=$dir/LaminarMic.driver
rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS"
cp core/audio/hal/Info.plist "$bundle/Contents/"
flags=(-std=c11 -Wall -Werror -O2 -arch arm64 -arch x86_64 -mmacosx-version-min=15.0 -framework CoreFoundation)
xcrun clang "${flags[@]}" -bundle core/audio/hal/driver.c -o "$bundle/Contents/MacOS/LaminarMic"
codesign --force -s "${IDENTITY:--}" "$bundle"
xcrun clang "${flags[@]}" core/audio/hal/test.c -o "$dir/laminar-mic-test"
"$dir/laminar-mic-test" "$PWD/$bundle"
