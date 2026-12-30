# Windows host

## Build it

The Windows programs are built on a Mac or on Linux. On a Windows PC, a Linux of its own (WSL) does it: run `wsl --install -d Ubuntu-24.04` in a terminal as administrator, restart if it asks, and open Ubuntu. [Get the source and Rust](../../docs/build.md) there, in your Linux home folder. The packages for Ubuntu or Debian:

```sh
sudo apt install build-essential cmake curl git perl xz-utils nasm ninja-build
```

On a Mac you need CMake, and for the viewer nasm and Ninja (`brew install cmake nasm ninja`). Then, on both, [LLVM-MinGW](https://github.com/mstorsjo/llvm-mingw/releases), a compiler for Windows programs. It has to be this one, not your system's MinGW package. This gets the version for Linux on an Intel or AMD processor; on a Mac take the file for `macos-universal`:

```sh
curl -fLO https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
tar -xJf llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz -C "$HOME"
export PATH="$HOME/llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64/bin:$PATH"
```

And from the top folder:

```sh
rustup target add x86_64-pc-windows-gnu
bash hosts/windows/build.sh
bash clients/windows/windows.sh
```

The last line is for the viewer, and can be left out if you only share this PC. The host is `out/win/laminar.exe` with its helpers beside it, and the viewer `out/runs/desk2/laminar-viewer.exe`. [The app around both](../../clients/windows/app/README.md) is built on Windows and is the easiest to use.

Always replace `laminar-host.exe`, `laminar-allow.exe` and `Laminar Setup.exe` in the app's folder together, from one build. Setup starts the other two as administrator, and only those that it was built with. With others it ends with -7.

## Share without the app

Copy `laminar.exe` and `laminar-guard.exe` together into a folder of your own on the PC. `laminar-guard.exe` puts your screens back if the host ends badly. From WSL:

```sh
to="$(wslpath "$(cmd.exe /c 'echo %LOCALAPPDATA%' 2>/dev/null | tr -d '\r')")/LaminarHost"
mkdir -p "$to" && cp out/win/laminar.exe out/win/laminar-guard.exe "$to/"
```

Then in PowerShell on the PC's own desktop, not over SSH. The first command lets Laminar through Windows' firewall, only for your own network and Tailscale, and asks for an administrator:

```powershell
cd "$env:LOCALAPPDATA\LaminarHost"
Start-Process .\laminar.exe --firewall -Verb RunAs -Wait
.\laminar.exe --share --bind auto:8789 --lan
```

Leave it running. `auto:8789` listens on Tailscale's address if there is one, and `--lan` on your home network, unless Windows has that network marked as Public. `ipconfig` shows the PC's IPv4 address, which you type on the viewer. A new device shows four digits. Type them in a second PowerShell window in the same folder:

```powershell
.\laminar.exe --pair 1234
```

## What it does

The host encodes with an NVIDIA adapter with NVENC, or on Windows 11 with an AMD or Intel GPU that encodes HEVC (no AV1). An NVIDIA card that can't encode HEVC is passed over. Without any of these, as in a virtual machine, the processor does it with Windows' own H.264 encoder, which takes a few ms a picture at 1080p on a fast one. `LAMINAR_NO_HARDWARE=1` chooses that although there is a card. The host requires a desktop session and a direct UDP path to the viewer. It uses Windows Graphics Capture and negotiates AV1 or HEVC. Add `--hevc` to disable AV1. Sound (the default multimedia render mix) is sent unless you add `--no-audio`. While the person at the viewer does something, and for 10 s after, the host asks the driver to keep an NVIDIA card at full speed, so that a picture is encoded sooner. That costs power. It writes nothing into the driver's settings.

Known limit: with two AMD or Intel GPUs, the host takes the first that encodes, even if the chosen monitor is on the other one. Sharing that physical monitor then fails.

## Options

To listen on one address only, use `--bind WINDOWS_IP:8789`. Like every host, it gives the viewer a display at its own size, control and sound with no other flags. Use `--primary` or `--output N` to capture the primary or a zero-based output on the selected adapter instead. Without the virtual display driver the host shares the primary screen and says so at startup.

A new viewer shows four digits, which you type in the app on this PC or after `--pair`. Without `--share` the host can't take them. Each device keeps the pairing in its own key store, this PC in `phone.dpapi`, which Windows encrypts for your user (DPAPI). The host remembers up to eight viewers. Stop the host and run `laminar.exe --list-viewers` or `laminar.exe --remove-viewer ID` from the same folder to manage them. Disconnect the active viewer before switching. The host keeps listening when a viewer changes its size or connects again.

## Control from a paired viewer

Control is on by default. Use `--view-only` to turn it off. The viewer shows **Controlling** while the session is active. The host reports the session in its console. Pair only a trusted viewer. Windows routes keys to the foreground application, which can be on another monitor. An unelevated host cannot control elevated apps or UAC prompts. Leave the host unelevated.

A stationary drag stays held while the viewer sends heartbeats. Two seconds of silence releases it. The keyboard modifier buttons map ⌘ to Windows, ⌥ to Alt, ⌃ to Ctrl and ⇧ to Shift.

### Controllers

When a game holds the mouse, you can turn without reaching an edge. Laminar on a Mac, on Windows, on Linux, on the Steam Deck and in the browser locks your mouse for as long as the game holds it. Some older games turn by how far the Windows cursor moved. There, Windows' own mouse acceleration applies, as with a mouse plugged into that PC; clear "Enhance pointer precision" in Windows' mouse settings to turn it off.

With control on, a controller on the viewer becomes an Xbox Series controller on Windows and games' rumble goes back. This uses the signed virtual controller driver [libvirtualgamepad](https://github.com/Nonary/libvirtualgamepad), which `--drivers` puts in from the `drivers` folder beside the host. Without it the host says so at startup and offers no controllers. A controller that leaves the viewer is unplugged after 3 seconds.

`bash hosts/windows/pad_test.sh OUT` builds two tests. `pad-test.exe` uses a stand-in driver and touches nothing. `pad-live-test.exe` plugs in a real virtual controller for a few seconds, so never run it while someone uses the computer. Start it from a console window on the desktop, not over SSH: it needs the focus, and stops if it doesn't get it.

## Choosing a screen

The viewer remembers the screen for each computer. Choose it when connecting, or during a session under **Screen** in More.

- **Extended display:** once the viewer has proved who it is, the host attaches a virtual display (libvirtualdisplay, see drivers.h) at the requested size and makes it the temporary primary. The physical monitors stay active. The taskbar and new applications can move, including during a view-only session.
- **Exclusive display** is the default. It does the same and turns the physical monitors off until the session ends. Windows may move. The host checks that it can bring the monitors back before it turns them off.
- **The PC's own screen**, by its name, captures the existing primary at its current size without attaching a display. A host started with `--primary` always captures that screen.

When a viewer changes its size, such as a phone that is turned or a folding one that opens, it connects again. The host keeps the old display for up to 30 s meanwhile. Each paired viewer gets a stable monitor identity for each resolution and refresh rate.

The host watches for new application windows that open on another monitor. To move an existing foreground window during control, choose **Bring active window here** in More. Elevated windows and system surfaces are skipped. The host records the home placement before moving a new window.

### Sharp text on phones

A viewer with a 2x screen (the iPhones and the Duo) asks for a desktop drawn at twice its size in points. The host then attaches the virtual display at that size in pixels (for example 2304x1536 for 1152x768) and sets its scaling to 200%, so things keep their size and text is drawn with four times the pixels. Windows caps scaling by a display's size, so at a phone's landscape size (2532x1170 measured on the Windows PC) it stops short of 200%; the host then takes the largest step Windows allows and the log says so. Text is still drawn with the phone's pixels, just a little smaller. Any other session sets the virtual display to 100%, because Windows remembers a display's scaling by its identity. The physical monitors' scaling is never changed, and **Use this PC's screen** is never scaled.

Programs follow the change in one of three ways:

- **Per-monitor aware** programs redraw sharp at 200%, including ones already open that move to the virtual display. These include Explorer, the taskbar, Settings, Edge, Chrome, Firefox, Electron apps like VS Code and Discord, Windows Terminal, and current Office and Notepad.
- **System aware** programs keep the scaling Windows had when you signed in. Windows stretches them to 200%, so they are the right size but as soft as they were before sharp text. Many older Win32 tools and some launchers work this way.
- **Unaware** programs are stretched the same way.

No program ends up half-sized or smaller than without sharp text. Games that take over the screen draw at its full pixel size, which is sharper and costs more GPU time.

### Display recovery

On Windows 11, Laminar turns off “Minimize windows when a monitor is disconnected” only while a session holds the display. Laminar stores nothing for this change and leaves your saved setting alone.

Before attaching a display the host starts the guard and writes the original display paths, modes, primary, cursor position and visible application windows to `%LOCALAPPDATA%\Laminar\topology.bin`. Window records include the process image, a hash of the window class, the show state and the normal rectangle relative to the original monitor. The journal contains no titles. Changes to the display layout are volatile.

After attachment the host records where Windows placed each window. Before a handover or disconnect it compares that placement with the live window. If you moved a window to a physical display that will remain connected, that placement takes precedence. On disconnect the host restores the original primary or reactivates the physical paths before releasing the virtual display. It verifies the layout by device path and tries the saved modes and then the Windows display database if necessary. It refuses to drop unexpected displays.

The guard starts the same recovery immediately on host death. Once the display layout is verified, recovery puts displaced windows back and restores the cursor. Closed windows, windows of another process or class with the same handle, and unresponsive or inaccessible applications may be skipped. If display recovery fails, reconnect missing monitors before restarting the host. The next startup retries the retained journal, including older display-only records. PC-screen control also uses the guard to return the pointer. Audio capture reads the current playback mix and leaves endpoint selection to Windows. Keep both executables together and run unelevated.

## Diagnostics

Build with `FIXTURE=1 bash hosts/windows/build.sh` to include these switches. Reel sessions require a listen address.

- `laminar.exe --virtual --probe` requests a temporary 1920×1080 60 Hz display for the local capture check. Adding `--virtual` to `--reel 1080` presents the reel on the negotiated display and captures the monitor through WGC. If no provider is present, this test captures just its own physical window. The virtual reel uses a separate `virtual-test.dpapi` pairing, so use a dedicated test viewer.
- `laminar.exe --primary --probe` animates an owned patch, counts local captures and tries the first encode. It never connects or saves images.
- `python3 hosts/windows/reel.py RUN/source.bin reel.bin` extracts a 360-frame full-screen scene from a 1080p mirror tap. Place it next to the executable. `--reel 1080` or `--reel 1440` runs the GPU replay, with 90 pre-roll samples and 360 measured samples. Adding `--window` presents in an owned D3D window and captures only that window. A 60-second watchdog applies to tests. Test pairing files are separate. Reel audio tests clock loopback with silence and discard the actual mix.
- `--quality` requires a 1080p reel and a fresh `source.bin`. Use the simulator's mirror tap for the corresponding client samples.
