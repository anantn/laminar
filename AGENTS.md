# For agents working on Laminar

Laminar streams one computer's screen to another device and sends input back. One design serves desktop work and games: there are no modes, and nothing depends on which app is open. [How it works](docs/design.md) follows a picture through the code. Read it before you change the engine or the session.

## Where things are

| Folder | What |
|---|---|
| `core/engine` | what is sent and how: exact squares, video, rate, repair |
| `core/live` | a session: pairing, connection, pacing, input, sound, clipboard, logs. Its C interface is `core/live/include/Live.h`, which every host and app calls |
| `core/net`, `core/audio`, `core/code`, `core/locked` | encryption and transport, Opus, joining by a short code, unlocking a Windows PC |
| `core/apple` | Swift that the Mac host and the Apple apps share |
| `core/rendezvous` | host IDs and signalling for the NAT traversal tests |
| `hosts/{mac,windows,linux}` | capture, encoding, input and sound of each host: Swift, C++, C++ |
| `clients/apple` | the Mac, iPhone, iPad and Apple TV apps (SwiftUI) |
| `clients/windows` | the viewer for Windows, Linux and Steam Deck (Rust, SDL 3), and in `app` the Windows app around it (C#, WinUI) |
| `clients/android`, `clients/web`, `clients/deck` | Android (Kotlin, Rust), browsers, the Steam Deck's build |
| `tests` | the harness, simulated networks, scenes, performance check, conformance, fuzzing |
| `vendor` | patched copies of other projects. Change them only when nothing else works |

## Build and test

[Building Laminar](docs/build.md) has a command for each program, and [the tests](docs/build.md#test-your-change). Start with the smallest that covers your change. A new `test_*.py` runs by itself in `tools/python-tests.sh`.

- `cargo test --locked --release -p laminar-live --lib conform::` runs whole sessions between two ends in a few seconds.
- `cargo test --locked --release --workspace --exclude laminar-desktop` tests the core without SDL. It needs the programs `ffmpeg` and `ffprobe`.
- `bash clients/apple/check.sh` says in seconds whether all Swift programs still compile.
- `python3 tests/perf/perf.py` compares your engine with main's over three simulated links. Run it for a change in `core/engine`, `core/net` or `vendor`, and put its table in the pull request. It doesn't run the session around the engine: a change in the rest of `core/live` needs a test there.
- `tools/python-tests.sh` tests the scripts.

Don't call a change done because it compiles. Say what you ran, on which system, what came out, and what you didn't try. A number that got worse belongs in the pull request too.

## Rules that aren't visible in the code

- **Old and new versions talk to each other.** The two ends are rarely updated together. A new message or field needs a capability that both sides have ([protocol](docs/protocol.md)). Without it the old behaviour stays.
- **Generated files:** after a change to the C interface run `tools/header.sh`. After a changed text in an app run `python3 tools/texts.py`. Never edit `Live.h` or `texts/list.json` by hand.
- **No choice for the person where the program can measure.** Don't add settings for codec, data rate, quality or modes.
- **No waiting in the hot path.** Capture, encoding, sending and showing a picture each have their thread. Nothing there may wait for the network, a lock held for long, the disk or the interface.
- **A still screen sends no pictures.** Text at rest ends up exactly as it was on the computer.
- **Logs hold numbers and the names of systems, hardware and codecs,** and never pictures, sound, text, which key was pressed, window titles, addresses or names.
- **Security is not a place for shortcuts.** Whatever reads from the network checks lengths first. `tests/fuzz` throws random input at the packets, the first contact and the sealed connection. A new reader gets a test there. Nothing listens on a public address. Nobody gets in without a pairing.
- **The same thing has the same words in every app.** `python3 tools/texts.py --find WORDS` shows where a text is, `--change OLD NEW` changes it everywhere. The device that shows the picture is a "device" and the other one a "computer". People never read "host" or "viewer" in an app.
- **No code from other streaming programs.** Several are under the GPL. The one exception is a table that describes a controller, under the MIT License. What you take from elsewhere goes into [THIRD-PARTY.md](THIRD-PARTY.md).

## On somebody's computer

- A test that types, clicks, moves the mouse, changes the screen's size or records the screen touches the person's real desktop. Ask before you start one, or use a virtual machine or a hidden screen (`xvfb-run` on Linux).
- macOS remembers the permission to record the screen for each copy of an app. Starting a host from a new folder asks again. Never answer such a question for the person.
- Don't install drivers, open firewall ports or change system settings without being asked to.
- Never put keys, addresses, computer names, recordings or logs of a person into a commit, a test or an issue.

## Style

Little code, few files, no layers for later. Comments and texts in plain English, saying why, not what. Follow the file you are in. One topic a commit, with a first line that says what is different for the person using it. `main` reads as a list of milestones: a pull request goes in as one commit, and small repairs go into the commit of the version they belong to.
