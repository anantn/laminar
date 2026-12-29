# Building Laminar

You can build Laminar yourself on a Mac or a Linux computer, and the table below says what needs which. On a Windows PC, [use Linux inside Windows](../hosts/windows/README.md#build-it). Laminar has two sides: the **host** is the computer whose screen is shared, and the **viewer** is the device you use it from. On a Mac, one app does both.

You need `git` and `curl`. A Mac gets them with Xcode, and Ubuntu and Debian with `sudo apt update && sudo apt install git curl`. Then clone the source and install [Rust](https://rustup.rs):

```sh
git clone https://github.com/anantn/laminar.git
cd laminar
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
```

Please use rustup instead of your system's `cargo` package, because it installs the version of Rust that Laminar needs. Run all the commands on this page from the `laminar` folder.

| What | Build it on | Command | What it needs |
|---|---|---|---|
| Mac app | Mac | `bash clients/apple/apple.sh macos` | Xcode 27.3, CMake, and a certificate ([below](#on-a-mac)) |
| iPhone and iPad app | Mac | `bash clients/apple/apple.sh ios` | The same, and `rustup target add aarch64-apple-ios aarch64-apple-ios-sim` ([below](#on-your-iphone-ipad-or-apple-tv)) |
| Apple TV app | Mac | `bash clients/apple/apple.sh tvos` | The same, and `rustup component add rust-src` ([below](#on-your-iphone-ipad-or-apple-tv)) |
| Windows host | Mac, Linux | `bash hosts/windows/build.sh` | [Guide](../hosts/windows/README.md#build-it) |
| Windows viewer | Mac, Linux | `bash clients/windows/windows.sh` (after host) | The same |
| Windows app | Windows | [Guide](../clients/windows/app/README.md) | .NET 10 SDK |
| Linux host | Linux | `bash hosts/linux/build.sh`, and for Wayland `bash hosts/linux/wayland/build.sh` after it | [Guide](../hosts/linux/README.md) |
| Linux viewer | Linux | `cargo build --locked --release -p laminar-desktop` | [Guide](../clients/windows/README.md#linux) |
| Steam Deck viewer | Linux | `bash clients/deck/build.sh` | Docker |
| Page server for browsers | Mac, Linux | `bash clients/web/build.sh`, then `cargo build --locked --release -p laminar-web` | `rustup target add wasm32-wasip1`. On Linux, the packages `clang` and `llvm`. On a Mac, LLVM's `llvm-ar` on the PATH or in `AR_wasm32_wasip1` |
| Android app | Mac, Linux | `bash clients/android/android.sh` | The tools listed at the top of the script ([below](#on-your-android-phone-or-tablet)) |

## On a Mac

You need a Mac with an Apple chip and macOS 26 or later.

1. Install Xcode 27.3 from the App Store and open it once. If the build finds only the command line tools, run `sudo xcode-select --switch /Applications/Xcode.app`.
2. Install [CMake](https://cmake.org/download/) (or run `brew install cmake`).
3. In Xcode Settings under Accounts, add your Apple account, which can be a free one. Open Manage Certificates, click `+`, and choose Apple Development. If `security find-identity -v -p codesigning` lists several certificates, name yours in the next step: `IDENTITY="Apple Development: …" bash clients/apple/apple.sh macos`.
4. Run `bash clients/apple/apple.sh macos` and copy `target/live/macosx/Laminar.app` to Applications.

## On your iPhone, iPad or Apple TV

You need a device with iOS, iPadOS, or tvOS 26 or later, and everything from [the Mac section](#on-a-mac). Apple also requires a profile that names you, your device, and the app. Xcode creates one when you run an empty app once. Without a profile, `apple.sh ios` and `apple.sh tvos` build apps for the simulator only.

1. Connect an iPhone or iPad to the Mac and open Xcode, which pairs with it. An Apple TV pairs over the network in Xcode's Device Hub. On an iPhone or iPad, turn on Developer Mode in Settings under Privacy & Security.
2. In Xcode, create an empty project of the kind iOS App or tvOS App. Name it Laminar and use an organization identifier of your own, such as `com.example`. Select your team and your device, and run it once.
3. Choose Product, then Show Build Folder in Finder. `Products/Debug-iphoneos` or `Products/Debug-appletvos` contains the empty `Laminar.app`. Right-click it and choose Show Package Contents to find the profile, `embedded.mobileprovision`.
4. Build Laminar with that profile. For an Apple TV, write `TVOS_PROFILE` and `tvos` instead. If you have several certificates, add `IDENTITY` as described [above](#on-a-mac).

   ```sh
   PROFILE=/path/to/Laminar.app/embedded.mobileprovision bash clients/apple/apple.sh ios
   ```

5. Find the device's name with `xcrun devicectl list devices`, then install the app:

   ```sh
   xcrun devicectl device install app --device "My iPhone" target/live/iphoneos/Laminar.app
   ```

   For Apple TV, install `target/live/appletvos/Laminar.app`.

With a free Apple account, the app runs for 7 days. After that, run the empty project again and repeat steps 4 and 5. With a paid account it runs for a year. We use a paid account and haven't tried a free one.

## On your Android phone or tablet

Laminar needs Android 11 and a 64-bit ARM device. The build creates `target/android/gradle/outputs/apk/release/laminar-release.apk`. Turn on USB debugging and run `adb install -r` with that file, or copy the file to the device and open it there. Each computer signs the app with a key of its own. To install a build from another computer, remove the app first and pair again.

## Dictation

To recognize speech, a host needs version 0.6.0 of [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp/releases). A Windows host downloads it by itself. For a Mac or Linux host, download the archive for that system into a folder and set `LAMINAR_SPEECH` to the folder. The Mac build then includes it. On Linux, unpack it beside the host with `tools/speech.sh linux target/linux/speech-0.6.0`, or for Wayland with `tools/speech.sh linux target/linux/wayland/speech-0.6.0`.

The Mac and Windows apps have a switch for dictation. Without the apps, start the host once with `--dictation on`. With the Linux package that is `laminar --dictation on`. The host then downloads the speech model once, which is 541 MB from huggingface.co. On Windows it is 559 MB, including transcribe.cpp from github.com. Without these files, everything except dictation works.

## Test your change

These tests need no second computer, account, or recording:

| Test | Run | Needs |
|---|---|---|
| Core (engine, session, pairing, network) | `cargo test --locked --release --workspace` | `ffmpeg` and `ffprobe`. The desktop viewer also needs FFmpeg's libraries and SDL 3, or leave it out with `--exclude laminar-desktop`. On a Mac, Xcode |
| Quick session check | `cargo test --locked --release -p laminar-live --lib conform::` | |
| Fuzz packets, first contact, sealed connections | `bash tests/fuzz/run.sh` | About 20 processor cores |
| Scripts | `tools/python-tests.sh` | Python 3.12 or later, numpy, Pillow (OpenCV adds tests) |
| Delay, smoothness, looks, data | `tests/perf/perf.py` ([guide](../tests/perf/README.md)) | OpenH264 on Linux (`libopenh264-7` on Ubuntu 24.04) |
| Web viewer in Chrome | `node clients/web/test.mjs` (`pairing.mjs`, `voice.mjs` and, without Chrome, `retry.mjs` too) | Chrome, Node, three commands in [desk.mjs](../clients/web/desk.mjs) |
| Apple compilation | `bash clients/apple/check.sh` | Mac with Xcode |
| Core, scripts, Windows host, Apple, Swift | `./ci.sh scripts rust windows apple swift` | Mac setup above, cbindgen 0.29.2 |

After changing the C interface, run `tools/header.sh`. After changing what a host or viewer can do, run `cargo test --release -p laminar-live --lib caps::parity`. To show that a change to the engine helps, use the [harness](harness.md).

For every pull request, GitHub runs the core, script, and Swift tests, builds the programs, and compares the stream's performance with the main branch.

Before you send a change, please read [CONTRIBUTING.md](../CONTRIBUTING.md). Coding agents find their instructions in [AGENTS.md](../AGENTS.md).

## Where things are

[How Laminar works](design.md) follows a picture from screen to screen. The [protocol](protocol.md) covers what goes over the wire, and [pairing](pairing.md) covers how devices trust each other.

| Folder | Contents |
|---|---|
| `core` | Shared Rust: engine, session, network, audio, pairing |
| `hosts` | Mac, Windows, and Linux hosts |
| `clients` | The viewers |
| `tests` | Harness, simulated networks, scenes, conformance, fuzz tests |
