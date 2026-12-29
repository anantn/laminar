# Linux host

It shares the desktop you are signed in to, or a private one on a computer without a screen. Which program you need depends on the desktop:

| `echo $XDG_SESSION_TYPE` says | You need |
|---|---|
| `x11` | [the X11 host](#an-x11-desktop), `laminar` |
| `wayland` | [the Wayland host](#wayland-a-first-version), `laminar-wayland`. A `$DISPLAY` is set there too, but behind it are only older programs, not your desktop |
| `tty`, or nothing | [a private desktop](#a-computer-without-a-screen) for the X11 host |

## Install Laminar

From 0.14 on, [each release](https://github.com/anantn/laminar/releases/latest) has one package for the host and viewer together on each system. Installing it leaves sharing off if it was off. If you only want to view, you can also use the [Flatpak](https://laminardesktop.org/flatpak/Laminar.flatpakref). It stays viewer only and keeps its own pairings.

### Ubuntu 24.04, Debian 13 and newer

In the folder with the download, run:

```sh
sudo apt install ./laminar-desktop_*_amd64.deb
```

This takes the place of the old `laminar-host` package. Your pairings and sharing settings stay.

### Arch and Omarchy

```sh
sudo pacman -U ./laminar-desktop-*-x86_64.pkg.tar.zst
```

Answer `y` when asked to remove `laminar-host` or `laminar-viewer`, also for the names ending in `-git`. The new package takes their place and keeps your pairings and sharing settings.

To build from the newest commit, run `makepkg -si` in [`package/arch`](package/arch). It installs `laminar-desktop-git` in place of the download. If no graphics card can encode, install `openh264`.

Omarchy's firewall lets nothing in until you allow it. This opens the port that your devices connect to:

```sh
sudo ufw allow 8789/tcp
```

### Open another computer or share this one

Open **Laminar** or run `laminar-viewer` to use another computer. To share this one, choose **Share this computer with Laminar** or run `laminar` in a terminal on its desktop. Say yes to share now and after every sign-in. On Hyprland the host shares directly. On GNOME and KDE it asks through the desktop portal.

`laminar` lists this computer's addresses and takes the four digits of a new device. It uses Tailscale's address too if Tailscale runs. The package lets the person at the computer make the controllers that a viewer sends. `laminar --help` has the rest.

Remote sign-in works only on virtual computers with virtio graphics for now. Run `laminar sign-in on`, approve the administrator request and connect each device once with control. You can then sign in from that device using the keyboard. Run `laminar sign-in off` to turn it off.

After an update, a computer already sharing on 0.12 or newer changes over by itself when no device is connected and no program started through Laminar is still running. Coming from 0.10 or 0.11, run `laminar` once more or sign in again.

Settings go into `~/.config/laminar.conf`, one a line. On a computer without a card that encodes, such as a virtual machine, write `LAMINAR_NO_HARDWARE=1` there. In a container write `LAMINAR_ADDRESS=` with the address that other devices reach it by. Programs opened with “Start in” stay open after `laminar off`. After that and removing the package, the pairings are still in `~/.laminar`.

## Build it

On 64-bit Ubuntu or Debian. [Get the source and Rust](../../docs/build.md) first, and run everything from the top folder. These are the packages for the X11 host:

```sh
sudo apt install build-essential cmake curl git pkg-config libx11-dev libxext-dev libxfixes-dev libxtst-dev libpulse-dev libva-dev
sudo apt install x11-xserver-utils xcvt pulseaudio-utils
bash hosts/linux/build.sh
```

The second line is for the running host: it changes the screen's size with `xrandr`, and with `pactl` it passes on a viewer's microphone. This computer's speakers go on playing: muting them would mute the stream too. The result is `target/linux/laminar`. `NVIDIA_ONLY=1` builds without `libva-dev`, and then the host refuses Intel and AMD cards.

Then one of these, for what encodes the picture:

- an NVIDIA card: its own driver, 570 or newer (`nvidia-smi` shows it; on Ubuntu `sudo ubuntu-drivers install` gets one), and `sudo apt install nvidia-settings`;
- an Intel or AMD card: its VA-API driver, see below;
- none: `sudo apt install libopenh264-7` on Ubuntu 24.04, `libopenh264-8` on Debian 13.

## Build the .deb

On Ubuntu 24.04, build the X11 host above and the [Wayland host](#wayland-a-first-version) below first. With Docker and `dpkg-dev` installed, run:

```sh
bash clients/deck/build.sh
bash hosts/linux/package/deb.sh
sudo apt install ./out/linux/laminar-desktop_*.deb
```

The page for browsers is in a package only if `bash clients/web/build.sh` ran before the host was built (what that needs is in [the main guide](../../docs/build.md)).

Without the package, start the host by hand:

## An X11 desktop

In a terminal on that desktop:

```sh
target/linux/laminar "$DISPLAY" --lan
```

It says "Sharing" with the computer's name, and stays running. `--lan` listens on this computer's own Ethernet and Wi-Fi addresses, port 8789, and needs no Tailscale. Viewers can find it there by name (DNS-SD). Over Tailscale give the computer's own Tailscale IPv4 address instead of `--lan`, or both. A home address without `--lan` is refused, and so is any public one. Another port goes after the address, like `100.64.0.5:49873`. Nothing is installed as a service.

A new device shows four digits. Type them on this computer in a second terminal, also over SSH, as the user the host runs as:

```sh
target/linux/laminar --pair 1234
```

Up to 16 viewers can reconnect without another code. Disconnect the active viewer before switching. Anyone approved can see and control everything on this desktop. The host stores credentials in a mode 0600 file under `~/.laminar` (0700), for each display and address. Treat it as a private key. To revoke access, stop the host and start it once with the same display and address and `--list-viewers`, then with `--remove-viewer ID`. Changing from a Tailscale address to `--lan` alone means pairing again.

It listens again after a viewer leaves. `--once` ends it after one session.

## A computer without a screen

Xvfb is a screen in memory that only your user can reach. This starts one with a window manager and a terminal on it, so that there is something to see, and shares it:

```sh
sudo apt install xvfb xauth openbox xterm
xvfb-run -a -s "-screen 0 1920x1080x24 -nolisten tcp" sh -c 'openbox & xterm & exec target/linux/laminar "$DISPLAY" --lan --no-audio'
```

Pair as above. `--no-audio` is for a computer without a sound server. Xvfb keeps the size it was started with, so start it with the size you want. It takes no other from `xrandr` (tried with 21.1.12 on Ubuntu 24.04), and the host then logs "Could not switch to".

In a container, `--lan` needs the network of the computer around it (`docker run --network host`). In one with a network of its own, give the container's private address too: `10.0.0.2 --lan`. Publishing a container's port with Docker's `-p` opens it wherever that computer can be reached, which can include the internet. To pair, run the host's own program inside: `docker exec -u USER CONTAINER /path/to/laminar --pair 1234`.

## Encoders

The host picks its encoder when it starts. A card whose driver isn't ready ends it. Start it again then, or let whatever starts it for you do that. On a machine with both NVIDIA and other graphics, if the NVIDIA driver comes up late the host stays on VA-API until it restarts. An NVIDIA card that can't encode HEVC is passed over. If its driver said so by refusing, the host asks again between sessions, and ends once the card encodes, to be started again. The same binary runs on all of these:

- **NVIDIA**: GPU 0, through a driver with CUDA and NVENC API 13 support. It sends AV1 if the card encodes it and the viewer accepts it, otherwise HEVC. Tested on an RTX 4090. On an RTX 2080 Super only the encoder was tested, in HEVC. Install `nvidia-settings`: the host uses it to switch page flipping off while a viewer is here. Without it every second picture stays unseen.
- **Intel and AMD**: HEVC through VA-API, on the first `/dev/dri/renderD*` that encodes it. The user needs access to that device, usually through the `render` group. Intel needs Debian's `intel-media-va-driver-non-free` for that, because the free build has no HEVC encoder. A chip or a driver without HEVC encodes H.264 instead. Tested on Intel UHD (10th generation). Tested on AMD on a Steam Deck, with the viewer on the Deck itself: 1080p at 59 to 60 pictures a second, 1440p at 29.
- **No card that encodes**, such as a virtual machine: the processor does it, in H.264, through OpenH264 2.4 to 2.7. That is `libopenh264-8` on Debian 13 and `libopenh264-7` on Ubuntu 24.04. At 1080p a picture takes 6 to 7 ms on four cores of a fast desktop processor. A screen larger than 4K moves at half its size. `LAMINAR_NO_HARDWARE=1` chooses this although there is a card, for one that is too old. The library is never part of Laminar: H.264 is patented.

Sound comes from the default output. Set `PULSE_SOURCE` to another sink's `.monitor` source, or `PULSE_SERVER` to another PulseAudio or PipeWire-Pulse socket. Viewers show the computer's own name, or `LAMINAR_NAME` if it is set. `--no-audio` sends no sound, and `--view-only` takes no input.

## Sizes, windows and programs

A screen that a graphics card's driver runs takes the viewer's size for a session and goes back to its own afterwards: at once when the viewer disconnects, 30 seconds after a lost viewer's last sign of life, and at the next start after a crash. If that is another size than the screen has, and the screen lists it only at rates clearly below 60 Hz (59.94 is near enough) or not at all, the host adds a mode for it. A monitor or TV that takes such a mode but can't show it stays dark until the session ends; the stream is fine.

For a viewer with a dense display the desktop is drawn at 200%, and goes back with the size. Open GTK programs, Firefox and Chrome follow at once. Programs that read `Xft.dpi` when they start get it from their next start. The panels of GNOME and KDE keep their size: on X11, KDE takes a new scale only at the next login, and GNOME was not tried.

After a new size, windows larger than the screen or partly outside are brought inside it, and get their size and place back once the screen is as large as before. One that was resized by hand in the meantime stays that way. A game in full screen isn't touched, and a program with a minimum size keeps that.

"Start in" in the viewers also lists the programs that are open here. The one picked comes to the front and fills the viewer's screen, maximized, with its title bar and any panels still there. It opens first if it was closed. Its window goes back when the size does. This needs a window manager that maximizes windows; tried with openbox and xfwm4. Programs from Flatpak or another container are listed and filled, but not opened when closed (by the code; not tried).

## Wayland, a first version

`laminar-wayland` is a program of its own, for the desktop you are signed in to. It uses parts of the X11 host, so [build that](#build-it) first, with all its packages. Then:

```sh
sudo apt install libwayland-dev libwayland-bin libxkbcommon-dev libpipewire-0.3-dev libei-dev libsystemd-dev libdrm-dev
bash hosts/linux/wayland/build.sh
```

In a terminal on the desktop you want to share:

```sh
target/linux/wayland/laminar-wayland --lan
```

Over Tailscale give the computer's own Tailscale IPv4 address instead. A new device shows four digits. Type them in a second terminal:

```sh
target/linux/wayland/laminar-wayland --pair 1234
```

`--lan`, `--pair CODE`, `--pair`, `--list-viewers`, `--remove-viewer ID` and [`--page PORT`](../../docs/connecting.md) do the same as in the X11 host. Without `--lan` nothing on the home network can reach it. With it the host is found there by its name, and a new device still has to show its four digits: type them with `laminar-wayland --pair CODE`. It never listens on a public address.

`laminar-wayland --lan --check` says which of the two ways your desktop takes, and lists its monitors. It ends with an error code on KDE and GNOME, which is no fault. **Hyprland** gives the screen, mouse and keyboard directly. **KDE** and **GNOME** need their portal (`xdg-desktop-portal-kde` or `-gnome`) and PipeWire, which they bring along. They ask you once, in their own window, whether Laminar may share the screen and control it. On GNOME switch "Allow Remote Interaction" on there. In the picker, choose all the monitors you want to share. `--portal` takes the second way everywhere.

**The computer’s own screen** is shared at its current size. If that changes, the session ends. Connect again to see the new size. On KDE and GNOME, Laminar can use your saved permission again after you stop sharing or the portal restarts. Locking GNOME stops sharing until you unlock it.

**Extended display** adds a screen at the viewer’s size. On Hyprland, Laminar uses `hyprctl` to add the screen and Wayland’s output management protocol to keep its size, scale and refresh rate through a configuration reload. Changes to your own monitor’s rules take effect while you’re connected and stay after you disconnect. Laminar leaves your files alone. On KDE and GNOME run `laminar ask` once at the computer and let the desktop remember the second answer too. Both need libei 1.1 or later. KDE uses `kscreen-doctor` for scale and GNOME uses `gjs` for the layout. Without the controls or permission the viewer gets the computer’s screen.

**Exclusive display** turns off the computer’s monitor. Hyprland and GNOME offer it with one monitor. We tried both in a virtual machine with virtio-gpu. KDE keeps the monitor on.

Disconnect removes the viewer’s screen at once. After a lost connection it stays for about 30 seconds from the viewer’s last sign of life.

If you switch to a text console during Exclusive on Hyprland, the viewer’s screen stays until you switch back. As long as the host keeps running, you can reconnect with Exclusive at the same size. If the host is started again meanwhile, nobody can connect until you switch back. Pictures resume when you switch back to the desktop. For Extended or the computer’s own screen, switch back first. Even if you stop sharing with `laminar off` on the console, the monitor comes back when you return.

On Hyprland the monitor stays off through a configuration reload. If the helper that keeps it off stops, the host ends the session. When the monitor comes back it follows your current rules, including changes you made while connected. If the host and both helpers are killed together, start the host again. It reloads your rules and waits for the monitor to come on before removing the old viewer’s screen.

**Several monitors.** Pick one by name in the viewer or open a second one in another window. `--output NAME` sets the first monitor. On KDE and GNOME the viewer sees the monitors you picked in the portal.

**Sound** comes from the default output. Turn on the viewer’s microphone to make **Laminar-Mic** the default input here. The viewer opens its microphone only while a program records.

[Controllers](#games) work as on X11. A test program read the buttons and sticks of an Xbox pad and a DualSense, sent rumble back and saw both devices go away when the viewer left.

**Clipboard.** Copy text, pictures and files both ways while controlling the computer. If you gave GNOME permission before clipboard sharing was added, run `laminar ask` on that desktop, or `laminar-wayland --ask` if you start the host by hand. Saying no keeps your previous permission.

**“Start in”** lists open programs on Hyprland and KDE. Pick one and the host brings its window to the viewer’s screen and maximizes it. It opens the program again if you closed it. On Disconnect the window goes back to its monitor, size and state.

On GNOME the list starts with open programs, then favourites in dash order, then the rest of the applications menu by name. The host uses `gtk-launch`. The viewer’s separate display becomes primary. Foot and Files opened there. If a program is already open, it decides what to do. With Extended, Files kept its existing window on the computer’s monitor.

**Pointer.** On Hyprland 0.57.2 the pointer travels in the picture, so it moves with the picture’s delay. On Sway 1.12, KDE and GNOME the viewer gets the pointer’s shape separately.

**Games** get relative mouse movement. When a game hides the pointer and holds it in place through several moves, the viewer locks its mouse. After a second and a half without movement it lets go and checks again on the next move. Choose “Lock mouse” for a steady lock from the first move.

**10-bit colour.** A hidden 10-bit output on Hyprland gave 8 bits per colour. Red, green and blue arrived unchanged.

Tried on hidden screens with Hyprland 0.57.2, KDE Plasma 6.8.4 and GNOME 51.2 on an RTX 2080 Super. Physical monitors, HDR, 10-bit output on KDE and GNOME, Intel, AMD and Steam were not tried. On Sway we tried only the pointer on a hidden screen.

## Tier 2 test, for developers

This isn't needed to share a computer.

Use Xvfb, xauth, FFmpeg, pulseaudio and pacat on the host. The fixture starts its own display and an isolated Pulse server with one null sink. Use an empty, private runtime directory.

```sh
g++ -O2 -std=c++20 tests/conform/pattern.cpp -lX11 -o target/linux/pattern
ffmpeg -loglevel error -f lavfi -i sine=frequency=440:sample_rate=48000 \
  -ac 2 -t 60 -f s16le -y target/linux/tone.pcm
mkdir -m 700 -p target/linux/runtime
XDG_RUNTIME_DIR="$PWD/target/linux/runtime" LINUX_ADDR="$HOST_TAILNET_IP:49873" bash tests/conform/linux.sh
```

`build.sh` also checks the comparison of captured pictures, which needs no display. Name one to time real captures on it. Add `draw` to cover that display with a test picture for half a minute and check that each new picture wakes the capture; use a private one. `video DIR` covers a private `Xvfb -fbdir DIR` with a video whose pictures appear some time after their reports, as on a graphics card, and types letters below it. On an NVIDIA screen `small` times small squares drawn on a still screen, read by the X server and by the card, `stuck` checks that a card showing an old picture never gets through, and `pointer` that a very large pointer is out of the pictures within two seconds. That one fails beside a full card, a known limit that blocks nothing. `still` counts how often a screen without changes is read, with and without a compositor. `half` instead of `draw` counts the pictures caught between a clear and the drawing that follows.

```sh
g++ -std=c++20 -O3 -Itarget/linux -Icore/live/include -I. tests/conform/linux_capture.cpp \
  -lX11 -lXext -ldl -pthread -o target/linux/capture && target/linux/capture
```

On a Mac with hardware decoding, enter the code that the fixture prints (`Pair 12345678`, opened for tests only) when prompted by the shell below. The test sends a click and an A key to the private pattern window. Only run it against that fixture. The red square must turn blue and the viewer must decode the tone.

```sh
read -r LINUX_CODE
LINUX_CODE="$LINUX_CODE" LINUX_ADDR="$HOST_TAILNET_IP:49873" \
  cargo test --locked --release -p laminar-live --lib linux_session -- --ignored --nocapture
unset LINUX_CODE
```

The test adds `tests/profiles/lan.toml` to the real UDP path. Frame rows record capture and decode times, clock offset, cumulative incoming IP bytes, RTT, movie dimensions and layer readout time. Times are in nanoseconds. Compare captures using `decode + offset - capture`. The viewer does not present to a screen.

## Games

The Windows desktop viewer accepts `laminar-viewer.exe --game-hz=60` or `--game-hz=120`. Pair with the Linux mirror at its numeric address. Lock mouse in the quick menu toggles relative motion. The Windows viewer can send held USB keyboard usages to the Linux host. Use a US XKB layout and turn off Ctrl/Cmd swapping for games. XTest targets the X server, including a grabbed pointer. Games that require a kernel mouse or raw HID need additional support.

On X11 and Wayland, a controller on the viewer becomes a virtual Xbox 360 pad through /dev/uinput, which the host's user must be able to open. A PlayStation controller becomes a DualSense with touchpad, motion, lights and trigger effects through /dev/uhid, if the user can open that too and the kernel has its hid-playstation driver, and an Xbox pad otherwise. The driver also gives the desktop a touchpad, which moves the pointer on X11. Pointer motion from it wasn't tried on Wayland. For Steam and other games to read all of it, their user needs access to the new /dev/hidraw device, which Steam's own udev rules give. Neither device is open to ordinary users by default.

The host samples at the negotiated refresh (60 by default). A paced worker owns the private root capture. One slot is being written, one holds the latest available image, one stays with the encoder and the engine, and one is kept until the engine has taken the next image. With an NVIDIA card, look for `CUDA MIT-SHM pinned 4/4`. The driver can transfer even-sized game frames directly from pinned XShm memory into the NVENC input buffer while the engine computes damage. Unpinned or odd-sized sources use a synchronous copy.

On a screen that NVIDIA's X driver draws, the host reads it through OpenGL. The driver fetches a picture for XShmGetImage in pieces of 256 KB, and beside a game that fills the card each piece costs it about a millisecond: 63 ms for 2560x1440 on an RTX 2080 SUPER, so 15 new pictures a second. OpenGL has the card's copy engine fetch it in 1.1 ms, on a free and a full card. The X server confirms a few rows before each picture. `Screen read by the card` in the log says that it has confirmed enough of them, and `Screen read by the X server` that it didn't, or that another driver draws the screen. A pointer larger than the card can show is drawn into the screen by the X server, which then reads it. The host looks for such a pointer four times a second, so the first pictures can show it twice: about 0.1 s on a free card. Beside a full card it doesn't notice, and the viewer sees it twice all the time. Ordinary pointers aren't affected. Xvfb is a system-memory framebuffer, so the path still crosses PCIe. No NvFBC or CUDA toolkit required.

For an accelerated 1080p fixture install EGL and GLES3 development headers alongside the Tier 2 dependencies. Compile on the Linux test host and use the private runtime, tone and address from above.

```sh
g++ -O3 -std=c++20 tests/conform/linux_gpu.cpp -lX11 -lXext -lEGL -lGLESv2 -o target/linux/gpu
XDG_RUNTIME_DIR="$PWD/target/linux/runtime" LINUX_ADDR="$HOST_TAILNET_IP:49873" \
  LINUX_APP=gpu LINUX_HZ=120 bash tests/conform/linux.sh
```

Set the same `LINUX_HZ` on the Mac test command. Optional viewer variables are `LINUX_SECONDS` (6–45, default 12) and `LINUX_DOWN_BPS` (override the LAN profile's downlink). The demo renders a procedural tunnel using NVIDIA device EGL, then reads it back to present to Xvfb. It turns blue only on a click at the expected coordinates, relative motion of (+3, −2) under pointer grab and an A press. The fixture still requires the operator's pairing approval. When benchmarking, build the viewer test first so compilation does not consume the pairing or workload interval.
