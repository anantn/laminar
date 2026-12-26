# What Laminar uses from others

Laminar itself is under the [Apache License 2.0](LICENSE). This page lists everything else, by how it gets into a build.

## In this repository

| What | Where | Licence |
|---|---|---|
| Noto Sans, cut down to the characters the desktop viewer needs. Copyright The Noto Project Authors | `clients/windows/ui/fonts` | [SIL Open Font License 1.1](clients/windows/ui/fonts/OFL.txt) |
| The DualSense's descriptor and feature reports, from Punktfunk (Copyright (c) 2026 unom - Enrico Bühler), which has them from [inputtino](https://github.com/games-on-whales/inputtino) (Copyright (c) 2021-2024 Games on Whales) | `hosts/linux/dualsense.h` | MIT, text in the file |
| The message format of [libvirtualgamepad](https://github.com/Nonary/libvirtualgamepad). Copyright (c) 2026 Chase Payne | `hosts/windows/pad.h` | MIT, text below |
| Telling the step in System Settings from its windows' sizes, and the place beside its dialogs, adapted from [AccessGuide](https://github.com/jizhi0v0/AccessGuide). Copyright (c) 2026 AccessGuide contributors | `clients/apple/Guide.swift` | MIT, text below |
| The Steam Controller's Bluetooth reports and commands, after [SDL](https://github.com/libsdl-org/SDL). Copyright (C) 1997-2026 Sam Lantinga. Rewritten in Swift, so it is not the original software. The idea for reconnecting is from Punktfunk | `clients/apple/SteamPad.swift` | zlib, text below |
| [dimpl](https://github.com/algesten/dimpl) 0.10.0, renumbered, and [str0m-rust-crypto](https://github.com/algesten/str0m) 0.7.0, with post-quantum keys in DTLS 1.3. Each has a LAMINAR.md on what we changed | `vendor` | MIT or Apache 2.0, texts beside them |
| The descriptions of seven Wayland protocols, unchanged, from [wayland-protocols](https://gitlab.freedesktop.org/wayland/wayland-protocols), [wlr-protocols](https://gitlab.freedesktop.org/wlroots/wlr-protocols) and [wlroots](https://gitlab.freedesktop.org/wlroots/wlroots). Copyright holders in each file | `hosts/linux/wayland/protocols` | MIT, or the older permissive licence of X11 and Wayland, text in each file |
| A frame of the film [Spring](https://studio.blender.org/projects/spring/) in a picture. © Blender Foundation. Cropped and made smaller | `docs/pictures/hero.jpg` | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| The game [Low Sun](https://x.com/brandongalang/status/2135105706399613052) by @brandongalang in the same picture | `docs/pictures/hero.jpg` | No license named, shown with credit |
| A [black hole visualization](https://science.nasa.gov/svs/black-hole-accretion-disk-visualization/) by NASA's Goddard Space Flight Center/Jeremy Schnittman, and its description by Francis Reddy, in the same picture | `docs/pictures/hero.jpg` | [NASA's media guidelines](https://www.nasa.gov/nasa-brand-center/images-and-media/). NASA doesn't endorse Laminar |
| The game [DOGWALK](https://studio.blender.org/dogwalk): (CC) Blender Foundation \| studio.blender.org/dogwalk. Cropped, with a drawn controller laid over it | `docs/pictures/controller.jpg` | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| The wallpaper and the windows of macOS in screenshots, by Apple | `docs/pictures/*` | Apple's own, not under this repository's licence |

The icons in `clients/icons` and the app's own icons were drawn for Laminar.

Written here after published interfaces and descriptions, without their code: the control interface of libvirtualdisplay (MIT, `hosts/windows/virtual.h`), and the DualSense trigger layouts of Nielk1's TriggerEffectGenerator (MIT, `clients/apple/DualSense.swift`).

## Fetched while building

| What | For | Licence |
|---|---|---|
| Rust crates, listed with exact versions in `Cargo.lock` | everything | MIT, Apache 2.0, BSD, ISC, Zlib, CC0, Unicode or a choice that includes one of them. `jpeg-encoder` adds the IJG licence |
| [FFmpeg](https://ffmpeg.org) | the desktop viewer | LGPL 2.1 or later |
| [SDL 3](https://github.com/libsdl-org/SDL), with one line changed for Windows by `clients/windows/windows.sh` | the desktop viewer | zlib |
| [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers) | encoding on NVIDIA cards | MIT |
| [OpenH264](https://github.com/cisco/openh264)'s headers | encoding on the processor on Linux | BSD 2-clause |
| Windows App SDK and .NET | the Windows app | MIT, and Microsoft's licence for the Windows App SDK |
| [Sparkle 2.11.1](https://github.com/sparkle-project/Sparkle), only in a release (`UPDATES=1`) | updates of the Mac app | MIT, with parts under BSD 2-clause and zlib. The whole text goes into the app as `Sparkle-LICENSE.txt` |
| [WinSparkle 0.9.4](https://github.com/vslavik/winsparkle), only in a release's installer | updates of the Windows app | MIT, also for the Expat in it, and Apache 2.0 for its OpenSSL. The texts come with the app as `WinSparkle-license.txt`, and Apache 2.0 as `LICENSE.txt` |
| AndroidX, Jetpack Compose and [ZXing](https://github.com/zxing/zxing) | the Android app | Apache 2.0 |
| [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) with ggml, only if you give the build its archive | dictation, packed with a Mac or Linux host. A Windows host fetches it when dictation is turned on | MIT. Its licences come in the archive and go into the Mac app |
| Microsoft's Visual C++ runtime (`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`), only in the Windows installer | dictation on a PC that has none of its own | [Microsoft's licence for Visual Studio](https://visualstudio.microsoft.com/license-terms/vs2022-ga-community/), which lets apps bring these files along unmodified. They are Microsoft's and not open source: use them only with Laminar, and don't change them, take them apart or pass them on by themselves |
| [Playwright](https://github.com/microsoft/playwright) | recording the test scenes, only if you ask for it | Apache 2.0 |
| libva, libdrm and libxcb-present, copied from Valve's Steam Runtime | spare copies in the Steam Deck package | MIT |

The scripts that pack a download put all of these texts into it as `THIRD-PARTY.txt`, by `tools/notices.py`. `cargo tree` prints which crates go into which program. Anyone else who hands out built programs has to pass these licences on too. FFmpeg's asks for more than a notice: people must be able to swap in their own copy of it. This repository has all it takes: the scripts name FFmpeg's version and where its source is, and build it unchanged.

## Not in this repository

- **OpenH264's library** is taken from the Linux system it runs on. H.264 is patented, so check what that means for you.
- **The speech model** for dictation, NVIDIA's `parakeet-unified-en-0.6b`, is downloaded only when someone turns dictation on. It is under the [NVIDIA Open Model License](https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/).
- **The two Windows drivers**, for a virtual display ([libvirtualdisplay](https://github.com/Nonary/libvirtualdisplay)) and for controllers ([libvirtualgamepad](https://github.com/Nonary/libvirtualgamepad)), are by Chase Payne under the MIT License below, with signatures by the SignPath Foundation. The Windows installer brings them. This repository holds only their two signature files, in `tools/installer/signed`, and `tools/installer/drivers.sh` fetches the rest from the author's releases.

## MIT License (libvirtualgamepad, libvirtualdisplay, AccessGuide, and in the Windows app .NET and the Windows App SDK)

Copyright (c) 2026 Chase Payne\
Copyright (c) .NET Foundation and Contributors\
Copyright (c) Microsoft Corporation\
Copyright (c) 2026 AccessGuide contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## zlib License (SDL)

Copyright (C) 1997-2026 Sam Lantinga <slouken@libsdl.org>

This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held liable for any damages arising from the use of this software.

Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and redistribute it freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If you use this software in a product, an acknowledgment in the product documentation would be appreciated but is not required.
2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution.
