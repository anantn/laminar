# Laminar desktop viewer

## Windows

Build the host first, then this from the repository root with `bash clients/windows/windows.sh`.
[The host's guide](../../hosts/windows/README.md#build-it) lists the tools for both. The script builds pinned
SDL3 and FFmpeg archives under `target/desk2`. Set `OUT` to override `out/runs/desk2`.
The Windows package consists of `laminar-viewer.exe` and `Laminar.cmd`. Keep them
together in a writable, private folder. No third-party DLLs are needed alongside them.

The exe opens Computers. The launcher connects to the first computer in the list;
pass `--computer=ADDRESS:PORT` to name one. A host started with `--desktop virtual --desktop-viewer` instead creates
an extended Mac display sized to the window.

The image is drawn at the largest whole-pixel scale that fits (1:1 for a host's
1920×1080 on a 1080p monitor or a larger window), otherwise letterboxed with
linear filtering.

1. Open the launcher or select **Add computer** in the exe, enter the computer's address and choose **Continue**.
2. Type the four digits it shows on the computer you want to use.
3. Subsequent launches reuse the pairing. Use the exe's computer list to forget a pairing.
   Windows saves credentials with user-scoped DPAPI in `computers.dpapi` beside the exe,
   an installed copy in `%LOCALAPPDATA%\Laminar\Viewer`. Keep the folder private. It also contains `window.json` and per-session CSV files.

Use `Laminar.cmd --fullscreen --monitor=2` for the middle of three monitors
(numbered from 1 in desktop order, left to right). Alternatively move the window
and press Ctrl twice, then F. Monitor, placement, fullscreen and modifier choice persist.
Use `--windowed` to override fullscreen. Each stable resize or DPI change on a
virtual connection renegotiates after 350 ms by reconnecting. Moving windows
between extended displays may be necessary after the Mac display is recreated.

The request uses physical pixels up to 3840 per side and 3840 × 2160 total.
Windows scaling of 150% or higher requests 2× HiDPI for even dimensions.
Other sizes request 1×. Fractional Mac scaling is unavailable. At default zoom,
matching pixels draw 1:1. A differently sized fixed mirror fits with nearest
sampling. Windows requires the SDL Direct3D 11 renderer. Where the graphics card
can't decode, the processor does.
FFmpeg passes each D3D11VA texture slice directly to the video processor.
Sparse updates merge selected regions on the GPU. Exact tiles and cursor pixels
are uploaded separately.

To play on a Linux mirror, start `laminar-viewer.exe --game-hz=60` or
`laminar-viewer.exe --game-hz=120` and select the Linux address. The rate
applies to connections in that process. Lock mouse in the quick menu toggles relative motion.

## Controls

| Control | Effect |
|---|---|
| Ctrl twice, then F | Toggle borderless fullscreen |
| Ctrl twice, then Q, or Back + Start | Leave the session. Ctrl+Shift+Q goes to the host, where a Mac asks to log out |
| Ctrl twice, then R | Lock or release the mouse, for games. Focus loss restores absolute mode. While a game holds the mouse, the viewer locks it by itself, also when its window comes back to the front |
| Ctrl twice, then M, with a Mac | Swap Ctrl and Windows key mapping. Default `--win-cmd` maps Win to Command and Ctrl to Control. `--ctrl-cmd` reverses them |
| Esc or B in menus | Go back. Esc also cancels a reconnect wait |
| Mouse and wheel | Absolute pointer, dragging and smooth scrolling |
| Keyboard | Physical key presses and releases with a compatible Windows viewer and Mac or Linux host. Older hosts use text and shortcut events |
| Touchscreen or reported touchpad | Direct or relative gestures, two-finger scrolling and pinch zoom. Double two-finger tap resets the view |
| Gamepad | Four slots and rumble when negotiated. Steam Input mouse events follow the mouse path |

With control granted the focused Windows stream grabs keyboard shortcuts.
Alt maps to Option. Ctrl+Alt+Delete stays on Windows. Release focus or leave the
session to restore normal local shortcuts. Playback uses 48 kHz stereo. The microphone
has its row in More ([microphone.md](../../docs/microphone.md)).
Text, images and files copied on one side paste on the other, and files dropped on
the picture are pasted there, after a click where they fell: a drop on a button presses it
([clipboard.md](../../docs/clipboard.md)). Saved Windows sessions
retry transient transport failures after 0.5 to 8 seconds. Individual connection
attempts and host approval are synchronous.

Each Windows stream writes `session-<id>.csv` including the host report ID,
dimensions, D3D11 frame count and audio device status. Submission timestamps
do not measure physical scanout.

## Linux

The viewer remembers a window for each monitor arrangement. On X11 it can put
the window back at its saved position. On Wayland the compositor chooses the
position. The viewer can restore size, maximisation and full screen, and suggest
which output to use for full screen.

[Get the source and Rust](../../docs/build.md) first, and run everything from the top folder. The packages for Ubuntu or Debian:

```sh
sudo apt install build-essential cmake curl git pkg-config ninja-build libavcodec-dev libavutil-dev libswscale-dev libffmpeg-nvenc-dev libxcb1-dev libxcb-present-dev libx11-xcb-dev libdrm-dev libegl-dev libgl-dev
```

The viewer also needs SDL 3.4 or newer. Ubuntu 26.04 has it: `sudo apt install libsdl3-dev`. Ubuntu 24.04 has none and Debian 13 an older one, so build it there, into a folder of its own:

```sh
sudo apt install libxext-dev libxrandr-dev libxfixes-dev libxcursor-dev libxi-dev libxss-dev libxtst-dev libxkbcommon-dev libwayland-dev wayland-protocols libasound2-dev libpulse-dev libpipewire-0.3-dev libudev-dev libdbus-1-dev
curl -fLO https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22.tar.gz
tar -xzf SDL3-3.4.22.tar.gz -C "$HOME"
export SDL3_DIR="$HOME/.local/sdl3" PKG_CONFIG_PATH="$HOME/.local/sdl3/lib/pkgconfig" LD_LIBRARY_PATH="$HOME/.local/sdl3/lib"
cmake -S "$HOME/SDL3-3.4.22" -B target/sdl3 -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$SDL3_DIR" -DCMAKE_INSTALL_LIBDIR=lib
cmake --build target/sdl3 --target install
```

The `export` line counts for this terminal only. The viewer needs its `LD_LIBRARY_PATH` each time it starts.

```sh
cargo build --locked --release -p laminar-desktop
target/release/laminar-desktop
```

Choose **Add computer**, enter the address of the computer you share and choose **Continue**. It shows four digits to type on that computer, and then the picture.

For the Steam Deck and other Linux computers `bash clients/deck/build.sh` (with Docker) and then `bash clients/deck/flatpak/flatpak.sh` (with Flatpak) make one file that installs with a double click or `flatpak install --user out/deck/Laminar.flatpak`. It brings its own SDL and FFmpeg.

The graphics card decodes through VAAPI, or CUDA on an NVIDIA card. FFmpeg needs H.264 and HEVC, which Ubuntu's and Debian's packages have. `SDL3_DIR` and `FFMPEG_DIR` name copies of your own, as absolute folders with `include` and `lib` in them. On a Mac the same command builds this viewer for development, with VideoToolbox and Xcode. The tests:

```sh
cargo test --locked --release -p laminar-desktop
cargo test --locked --release -p laminar-live --lib conform::
```

Start `laminar-desktop` with optional `--fullscreen`. These builds offer 1920×1080
at 60 Hz and fit the host image locally. The D-pad selects digits and punctuation.
A adds a character, X erases and Start advances. A keyboard or taps on the
character strip also work. Unix saves private credentials as plain JSON in
`computers.json` under SDL's Laminar/Desktop preferences directory with mode 0600.
