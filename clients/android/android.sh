#!/bin/bash
# Build the Android app: target/android/gradle/outputs/apk/release/laminar-release.apk
#   bash clients/android/android.sh
# Needs ANDROID_HOME (platform 36, build tools 36.0.0, an NDK), JDK 21, Gradle 9.5 or later,
# CMake and `rustup target add aarch64-linux-android`.
#
# For other people it has to be signed with a key of your own: a phone takes no update that is signed with another.
#   keytool -genkeypair -keystore laminar.keystore -alias laminar -keyalg RSA -keysize 4096 -validity 10000 -dname CN=Laminar
# asks for its password. Keep the file and the password safe, and never in the repository. Then
#   LAMINAR_KEYSTORE=/path/laminar.keystore LAMINAR_KEYSTORE_PASSWORD=… bash clients/android/android.sh
#   For our release page also UPDATES=1: that one looks for the next version (docs/updates.md).
# BUNDLE=1 also makes what Google Play takes: target/android/gradle/outputs/bundle/release/laminar-release.aab
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${ANDROID_HOME:?}"
# The newest NDK. Two names for it: this script reads the first, Opus the second.
export ANDROID_HOME ANDROID_NDK_ROOT=${ANDROID_NDK_ROOT:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}
export ANDROID_NDK_HOME=$ANDROID_NDK_ROOT
# The debug key every build signs with: a phone refuses an update signed with
# another, and removing the app first loses its computers.
[ -d "$ANDROID_HOME/user" ] && export ANDROID_USER_HOME=$ANDROID_HOME/user
bin=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
export CC_aarch64_linux_android=$bin/aarch64-linux-android30-clang AR_aarch64_linux_android=$bin/llvm-ar
export CXX_aarch64_linux_android=$CC_aarch64_linux_android++ CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
cargo build --locked --release -p laminar-android --target aarch64-linux-android ${FEATURES:+--features "$FEATURES"}
mkdir -p target/android/jni/arm64-v8a
cp target/aarch64-linux-android/release/liblaminar_android.so target/android/jni/arm64-v8a/
mkdir -p target/android/notices
cp LICENSE target/android/notices/LICENSE.txt
python3 tools/notices.py target/android/notices/THIRD-PARTY.txt aarch64-linux-android
gradle -q -p clients/android --no-daemon --project-cache-dir "$PWD/target/android/cache" assembleRelease ${BUNDLE:+bundleRelease}
