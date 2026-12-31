# Laminar

<p>
  <a href="https://laminardesktop.org"><img src="docs/pictures/hero.jpg" width="100%" alt="A TV, a Steam Deck, a Mac, a Windows laptop, a folding phone and an Android phone side by side, each showing another computer's screen: a film, a game, a terminal, a web page"></a>
</p>

<p align="center">
  <a href="https://laminardesktop.org"><b>laminardesktop.org</b></a> | Downloads:
  <a href="https://github.com/anantn/laminar/releases/download/v0.16/Laminar-0.16.dmg">Mac</a>,
  <a href="https://github.com/anantn/laminar/releases/download/v0.16/Laminar-0.16-Setup.exe">Windows</a>,
  <a href="https://laminardesktop.org/#linux">Linux</a>,
  <a href="https://apps.apple.com/app/id6852198796">iPhone and iPad</a>,
  <a href="https://laminardesktop.org/#android">Android</a>,
  <a href="https://laminardesktop.org/#appletv">Apple TV</a>,
  <a href="https://laminardesktop.org/#deck">Steam Deck</a>,
  <a href="docs/connecting.md#in-a-browser">Browser</a>
</p>

Laminar is a free, open-source app for remote desktop and game streaming. It is built around these principles:

- **Move freely between desktop work and games.** Text stays close to pixel-perfect for busy desktop work, while games and video get smooth motion and low input latency. Laminar uses hardware encoding and decoding for video wherever your devices support it, and also figures out which parts of the screen need crisp text and which are rendering motion.
- **Deliver high video quality at a given bitrate.** The host and the viewer choose a codec that both support (we choose between AV1, HEVC, and H.264), and the bitrate continuously adapts to your network. No configuration required.
- **Feel at home on the device in your hands.** You can tap the screen directly or use it as a trackpad, copy and paste, drag and drop files, play with a controller, speak through your microphone, and dictate text. A quick menu keeps your favorite shortcuts close.
- **Free, open-source, and local.** Laminar is licensed under [Apache 2.0](LICENSE). It is designed to run entirely locally, end-to-end encrypted, with no cloud services or accounts required. [Tailscale](https://tailscale.com/) is recommended and natively supported if you desire access across the internet.

> [!WARNING]
> **Laminar is alpha software.** It’s still early in development, so expect bugs. If something goes wrong, please [file an issue](https://github.com/anantn/laminar/issues/new?template=bug.yml).

## Features

Laminar offers a quick menu to make it easy to control your computer from a mobile device. You can switch windows, search, show the keyboard, start dictation, or open apps. It is fully customizable, so you can invoke any action or app you like, such as Spotlight or Skydive. **Press <kbd>⌘</kbd> twice on a Mac, or <kbd>Ctrl</kbd> twice on Windows and Linux.** On a phone or tablet, **swipe in from the left or right edge.**

<p>
  <img src="docs/pictures/quick-menu.jpg" width="100%" alt="The quick menu open over a Mac host's screen, with Switch windows, Use pointer, Dictate, Spotlight, Show keyboard, Return, Skydive and Laminar">
</p>

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/pictures/skydive.jpg" width="100%" alt="Skydive on the host, listening through the viewer's microphone">
      <p><b>Microphone.</b> Apps on the host, such as Skydive, can use the viewer's microphone.</p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/pictures/dictation.jpg" width="100%" alt="Spoken sentences being typed into a terminal on a Mac host">
      <p><b>Dictation.</b> If your app doesn't support dictation, use the built-in dictation feature to type into any text area.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/pictures/files.jpg" width="100%" alt="Three photos dragged from the viewer's desktop into a folder on a Mac host">
      <p><b>Clipboard and files.</b> Copy files or clipboard content seamlessly between the viewer and host.</p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/pictures/controller.jpg" width="100%" alt="A game on the host, with a controller whose left stick and shoulder button are pressed">
      <p><b>Controllers.</b> Windows and Linux hosts work natively with a supported controller on the viewer.</p>
    </td>
  </tr>
</table>

See more at [laminardesktop.org](https://laminardesktop.org).

## Install

| Platform | Host | Viewer | Get it |
|---|:---:|:---:|---|
| Mac with Apple silicon, macOS 26 or later | ✓ | ✓ | [Download for Mac](https://github.com/anantn/laminar/releases/download/v0.16/Laminar-0.16.dmg) |
| Windows 11 | ✓ | ✓ | [Download for Windows](https://github.com/anantn/laminar/releases/download/v0.16/Laminar-0.16-Setup.exe) |
| Linux with X11 or Wayland | ✓ | ✓ | [Host and viewer (.deb)](https://github.com/anantn/laminar/releases/download/v0.16/laminar-desktop_0.16_amd64.deb) or [viewer only (Flatpak)](https://laminardesktop.org/flatpak/Laminar.flatpakref) |
| Arch and Omarchy | ✓ | ✓ | [Host and viewer](https://github.com/anantn/laminar/releases/download/v0.16/laminar-desktop-0.16-1-x86_64.pkg.tar.zst) |
| iPhone and iPad with iOS or iPadOS 26 or later | | ✓ | [Get it on the App Store](https://apps.apple.com/app/id6852198796). Or [build it yourself](docs/build.md) |
| Android 11 or later | | ✓ | Use your Play Store Google account in both steps:<br>1. [Join the testers' group](https://groups.google.com/g/laminar-testers/about)<br>2. [Open the test page](https://play.google.com/apps/testing/com.dreambard.laminar), tap "Become a tester", then install Laminar from the Google Play link<br><br>Not found, or can't download? Check the account, then try again later. Google can take several hours. |
| Apple TV with tvOS 26 or later | | ✓ | Join TestFlight on your iPhone or iPad first, then [get it on TestFlight](https://testflight.apple.com/join/gZu9yyCe). Or [build it yourself](docs/build.md) |
| Steam Deck | | ✓ | [Flatpak](https://laminardesktop.org/flatpak/Laminar.flatpakref), installed in Desktop Mode |
| Browser | | ✓ | [Included with the host](docs/connecting.md#in-a-browser) |

1. **Install Laminar on the host and the viewer.**

   - On a Mac, drag it to Applications.
   - On Windows, run the installer (note: the installer isn't signed yet; choose *More info* and then *Run anyway*).
   - On Ubuntu and Debian, double-click the .deb file and choose *Install* (Ubuntu shows a *Potentially unsafe* note for apps from outside its store and asks once more), or install from the terminal:

     ```sh
     sudo apt install ./laminar-desktop_*_amd64.deb
     ```

   - On Arch and Omarchy, install from the terminal. Answer y to replace the old packages:

     ```sh
     sudo pacman -U ./laminar-desktop-*-x86_64.pkg.tar.zst
     ```

   - For the viewer only, also on a Steam Deck:

     ```sh
     flatpak install --user https://laminardesktop.org/flatpak/Laminar.flatpakref
     ```

2. **Turn on sharing on the host.** Open Laminar and choose *This Mac*, *This PC*, or *This computer*. macOS asks for a few permissions, and Laminar lists them on that page.
3. **Open Laminar on the viewer** and pick the host, or type its address. Type the pairing code shown by the viewer on the host machine.

<p align="center">
  <img src="docs/pictures/pairing.jpg" width="60%" alt="The viewer, an iPhone, shows four digits, and the same digits are typed on the host, a Mac">
</p>

At home, the host and the viewer only need to be on the same network. To connect from anywhere else, run [Tailscale](https://tailscale.com) on both. If the host doesn't show up, the [connection guide](docs/connecting.md) can help.

## More

[Build from source](docs/build.md) · [How Laminar works](docs/design.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Report a bug](https://github.com/anantn/laminar/issues/new?template=bug.yml) · [hello@laminardesktop.org](mailto:hello@laminardesktop.org)

Laminar is licensed under [Apache 2.0](LICENSE) and includes [third-party components](THIRD-PARTY.md).

<sub>In the top picture: [Spring](https://studio.blender.org/projects/spring/) by Blender Studio, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). [Low Sun](https://x.com/brandongalang/status/2135105706399613052) by @brandongalang. [Black hole visualization](https://science.nasa.gov/svs/black-hole-accretion-disk-visualization/) by NASA's Goddard Space Flight Center/Jeremy Schnittman. In the controller picture: DOGWALK, (CC) Blender Foundation | [studio.blender.org/dogwalk](https://studio.blender.org/dogwalk), [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).</sub>
