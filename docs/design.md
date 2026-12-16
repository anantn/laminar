# How Laminar works

Laminar sends one computer's screen to another, with input going back. It uses one design for desktops and games. There are no modes, and nothing in it depends on which app is open. This page follows a picture from the host's screen to the viewer's, step by step, with the code for each step. It then covers the ideas behind the design and what was tried and dropped. The [protocol](protocol.md) describes the messages on the wire.

## Layout

- `core/engine` decides what to send and how: the canvas, the video layer, the rate controller and repair.
- `core/live` is the session: pairing, the connection, pacing, input, audio and logs. It has a C interface (`core/live/include/Live.h`) that every host and viewer calls.
- `core/net` (ICE, DTLS, SRTP), `core/audio` (Opus) and `core/rendezvous` support it. The last one makes the ID by which a host is known. It also has an unfinished way for two networks to meet at a server, which no host or app uses.
- `hosts/mac`, `hosts/windows` and `hosts/linux` hold the platform code for capture, encode, input and audio.
- `clients/apple` is the SwiftUI viewer for iPhone, iPad, Apple TV and Mac. `clients/windows` is the Rust desktop viewer for Windows, Linux and, built by `clients/deck/build.sh`, the Steam Deck. `clients/android` is a first Android viewer.

## A picture's path

1. **Capture.** Each host captures the whole screen into a BGRA buffer.
   - Mac: ScreenCaptureKit (`hosts/mac/Host.swift`).
   - Windows: Windows Graphics Capture on D3D11 (`hosts/windows/capture.h`). It can also show a temporary virtual display instead of a physical monitor ([Windows guide](../hosts/windows/README.md)).
   - Linux: a screen read through XShm (`hosts/linux/capture.h`), or by the card itself where NVIDIA's driver draws it (`hosts/linux/card.h`). On a desktop with a compositor, a new picture wakes the capture instead of a timer.
   
   The host hands each picture to `live_frame`. If it already knows which 64-pixel squares changed, it uses `live_frame_mapped` instead (`core/live/src/ffi.rs`), or `live_frame_lent` if it can also leave the picture alone until the next one. Then the engine copies only what it has to keep.

2. **Decide what changed and who owns each square** (`core/engine/src/canvas.rs`).
   - The screen is a grid of 64-pixel squares (tiles), each with a version.
   - Every square is owned either by the **video layer** or by the **exact canvas**. The ownership map travels with each picture, and the viewer shows each square from its owner.
   - A history of recent activity per square, over consecutive half-second windows, tells sustained motion from a one-off change.
   - Small isolated edits go to the exact canvas at once as their own transaction: a typed character, a caret, a one- or two-square change.
   - Moving areas belong to the video layer.
   - A new page of text that is cheaper as exact pixels than as a picture is sent exactly, in full-width bands, so a newer capture can interrupt it.

3. **Encode the video layer** (`core/engine/src/video.rs`).
   - The engine encodes the full frame with the computer's hardware encoder, or on a Windows or Linux host without one with the processor. The ownership map says which squares the viewer takes from it.
   - Each platform supplies the encoder through the `Encode` callback in `Live.h`:
     - VideoToolbox on the Mac (`core/engine/Video.swift`)
     - NVENC, or D3D12 Video Encode on AMD and Intel GPUs, on Windows (`hosts/windows/encoder.h`, `d3d12_encoder.h`)
     - NVENC or VA-API on Linux (`hosts/linux/video.h`, `vaapi.h`)
   - The codec is HEVC, or AV1 where both ends support it, or H.264 where the viewer has nothing else or the processor encodes.
   - The engine sets the limits for every picture: the bit rate, a frame size limit, the quality range and when to refresh.
   - Under pressure, quality gives way first, then frame rate (down to 24 or 15 a second). The picture stays at native resolution, even at 400 kb/s. Only a link that stays below about 30 kB/s for 9 seconds gets a reduced size.
   - During broad, sustained motion, the encoder samples at the display's refresh rate, so a 60 Hz game is never locked to 30.
   - Neither end ever predicts tiles from decoded video.

4. **Sharpen when motion stops** (`canvas.rs`, `video.rs`).
   - The engine tracks the quality each square was last shown at. While any still square is still shown from a coarse picture, it keeps working on it until nothing is owed, and then goes silent.
   - The video layer can refine the square, or the exact canvas can take it over.
   - A repeat of a still screen is a picture like any other and waits its turn in the queue.

5. **Pace, protect and send** (`core/live/src/pacer.rs`, `core/live/src/stamp.rs`, `core/engine/src/repair.rs`, `core/net`).
   - A pacer thread sends each picture's datagrams against deadlines in the capture clock. It doesn't wait on the encoder or the UI.
   - The first fragment of each picture carries its capture time and cursor, and retransmissions keep the original stamp.
   - Media is SRTP over a direct UDP path found with ICE (`core/live/src/ice.rs`).
   - Loss is repaired with parity and selective retransmission.
   - Every fragment carries a cumulative cut point, so even a lost header can be recovered.

6. **Measure the link** (`core/engine/src/rate.rs`).
   - The viewer stamps each datagram as it reads it, and returns receipts. The controller works out the delivery rate from paced trains of packets.
   - It cuts capacity when the minimum forward delay shows a standing queue. Loss with flat delay, such as Wi-Fi noise, is repaired, not treated as congestion. Heavy loss that goes on makes it try a lower rate, and keep it only if that helps.
   - A new picture's size is priced against what the link can deliver in about half a second. No unverified history can buy a large first picture.
   - Each cut is logged with its rule and evidence.
   - A viewer can set a bandwidth cap. Automatic is the default.

7. **Receive and decode.**
   - The viewer reads the media socket on its own thread (`core/live/src/reader.rs`), so arrival times stay the network's while a decode is running.
   - Apple viewers decode with VideoToolbox.
   - The desktop viewer decodes with FFmpeg (`clients/windows/src/decode.rs`). It presents through D3D11 on Windows, and through OpenGL on EGL on Linux and the Deck, importing VA-API surfaces without a copy. On an NVIDIA card under Linux, NVDEC decodes and the picture is copied into the texture on the card.

8. **Composite and present.**
   - The viewer draws the exact canvas and the video layer together, square by square, from the ownership map. On Apple this is the `composite` shader in `clients/apple/Surface.swift`.
   - Each output pixel belongs to one layer and filters only that layer's pixels, so stale canvas under video never bleeds into the edges of a patch.

Input goes the other way (`core/live/src/input.rs`, `motion.rs`):
- Keys use USB HID usages.
- Pointer motion is sent as cumulative movement since the last reliable boundary, so a lost packet can't misplace a click.
- Controllers have their own negotiated channel, with rumble and haptics coming back (`core/live/src/game.rs`).
- Audio is Opus in both directions (`core/audio`, `core/live/src/sound.rs`).

## Connecting and pairing

- A host listens on the address it's given, usually its Tailscale address. With `--lan` it also listens on the computer's own Ethernet and Wi-Fi addresses, with one gate and one pairing vault for all of them (`core/live/src/listen.rs`).
- Pairing is a fresh PAKE over the signalling connection. The new device shows four digits, and someone types them at the computer ([pairing.md](pairing.md)). The older way, eight digits shown on the computer, still works. No code is ever sent.
- Guesses and silent connections are limited (`core/live/src/gate.rs`).
- A paired viewer reconnects without a code. A second viewer can take over a running session.

## Logs

- Each side writes one row per picture, joined by picture number (`core/live/src/frames.rs`), plus a summary row each second with hardware, codec and load (`seconds.rs`). One switch turns logging off, and a size limit applies per machine (`logs.rs`).
- Logs never hold pixels, window titles, addresses or which key was pressed: input rows hold only a class and a time.

## Ideas behind the design

- **One design, measured, not guessed.** The same code serves typing, scrolling, video and games. It reacts to what the picture costs to send and what the link delivers. It never looks at which app is open to decide how to send a picture.
- **Text is sent exactly when that is cheaper or more urgent.** Video is for motion. The exact canvas is for small edits and for finishing still areas, so text ends up sharp without waiting for the encoder to get there.
- **Delay is the signal, not loss.** Home Wi-Fi drops packets without being full. A standing queue lowers the rate at once, loss alone only after a trial.
- **Native resolution as long as possible.** Quality and frame rate give way first.
- **The viewer's own timing is part of the network.** Reading on a separate thread and stamping on arrival keeps decode time from looking like a slow link.

## Tried and dropped

- **Tiles as the main path.** Early versions sent most of the screen as compressed 64-pixel tiles, with a separate "remote" path for video. A sweep of squares filling in after motion was the visible cost. The tile path and its modes were deleted in favour of one hardware video stream with exact patches.
- **Normal and Game modes.** A user-chosen mode switched the rate and encoder policy. It went with the tiles. Content and link measurements now decide. What is left is the choice of 60 or 120 pictures a second.
- **Full colour (4:4:4).** Built for Mac hosts with a setting on every viewer. It showed no visible gain in use and cost more on some links. It was taken out.
- **Video slots** for repairs. They caused longer freezes on some home Wi-Fi patterns.
- **Software encoding as an equal path.** A graphics card always encodes when there is one. Only a Windows or Linux host without one lets its processor do it, in H.264, so that virtual machines and old servers can share their screen too.

## Fine type over a uniform field

`protect_text` (`core/engine/src/region.rs`) codes a single column of fine type on a flat background exactly, inside the same ordered update as the video picture. It rejects textured backgrounds before doing a full compression pass. Its budget depends on the link rate.
