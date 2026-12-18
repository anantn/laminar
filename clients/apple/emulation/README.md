# Signed desktop replay

Run `clients/apple/emulate.sh cell-fit studio` from the checkout on the Mac. Use
`SEED=2 clients/apple/emulate.sh cell-fit80 studio` for another seed and 80 ms
base RTT. The same command accepts `lte-tmobile` and `lte-verizon`.
The harness verifies the pinned trace files and fetches missing ones.
Three additional profiles stress the fitted link. Use `cell-uplink` for
1% uplink loss, `cell-step` for a 25 ms RTT increase after five seconds,
and `cell-loss` for 2% loss in each direction and a 700 kbps trough.
Use a fresh `OUT` directory or look under `out/emulation`.

The host argument selects the local signed Mac fixture. Use `SKIP_BUILD=1`
to reuse the matching fixture built by `bash clients/apple/emulation/build.sh`.
The viewer is installed directly from `target/live/iphonesimulator/Laminar.app`
with Bonjour disabled and a direct loopback connection. There is no remote
launcher. The runner uses the existing Mac signing setup, Xcode, Cargo, uv,
Python 3.13, timeout, the workload reel, and the
iPhone Duo simulator. The simulator app has a separate identifier.
The host opens a private loopback listener on 49785 and a window it
owns. All scripted input terminates in that window's workload model.
No desktop input, physical device, or production pairing is needed.
Use one trial at a time. The script verifies the Apple Development
signature and host identifier, copies the selected build into
`~/Applications/Laminar Trial.app`, and launches only that fixed path.
Never launch a saved bundle directly. Stop if macOS asks for capture
approval and leave the dialog untouched.

## Reading a run

- `simulator.mov` is the original variable-frame-rate recording.
  The cyan opening flash maps the display rectangle and the simulator
  clock to the Mac's monotonic clock. The default records display 1
  on the folded simulator. A different posture may need `DISPLAY_ID`.
- `side-by-side.mp4` shows the current source on the left and the
  simulator crop on the right. Sampling holds each image until a new
  one is available. The magenta square is the cursor test sprite.
- `score.json` includes a downlink Mbps value for each second.
  Three-element distributions contain median, 95th percentile and
  maximum. Distances use the 1920×1080 source coordinate system.
  Duplicate and missing markers are counted separately. Trial input
  runs through the viewer's absolute and relative action paths.
- `frames.csv` records GPU completions, the simulator's presentation
  proxy. Gaps use distinct captures in scroll, window drag and video.
  A stall exceeds 250 ms. Typing uses the first completion showing a
  changed capture after key dispatch. Several keys can share one echo.
- `quality.csv` scores each recorded frame at 480×270. SSIM compares
  simultaneous frames. Matched SSIM uses the most recent completion's
  capture time. The SSIM means weight recorded frames equally. The
  swap heuristics require two successive samples at or above 0.70
  for coherence and 0.90 for readability. Neither tests glyph accuracy.
  Swap samples use elapsed times of 100, 300, 1000 and 2000 ms.
  Dip measures the largest decline from a running peak between one
  second and 2.8 seconds after replacement.
- `source.raw` stores a little-endian UInt64 nanosecond timestamp then
  480×270 BGRA pixels for each capture. Restore compressed sources
  with `zstd -dk source.raw.zst` in the run directory before rescoring
  from the checkout with `target/score-env/bin/python clients/apple/emulation/score.py RUN`.

Set `IDLE_MINUTE=1` to hold the first desktop for 30 seconds, type for
five, scroll for five, perform three replacements at 40, 43 and 46 s,
then play four seconds of video and hold the last image. The default
mixed minute also exercises the pointer and drag. Both send real
scroll deltas alongside the scripted page and report input delivery by
sequence number for samples that reach the host. Coalesced samples
have no individual latency. Decode-to-GPU time ends at command
completion and excludes panel scanout.


## Native RGB measurements

The mixed and idle fixtures also save `source.bgra` and `composite.bgra`.
They are deleted once the run is scored; `KEEP=1` keeps them.
Allow about 20 GiB per mixed run before compression. Each record is a
little-endian UInt64 uptime in ns followed by tightly packed 1920×1080 BGRA.
Source timestamps match `source.raw`. Input is either the captured BGRA
or the full-size RGB rendering of the encoder's NV12 input, before video
compression. This cannot measure chroma lost during NV12 capture itself.
The simulator repeats its actual Metal composite with an identity view at
source resolution in the same command buffer. This excludes screen scaling,
the local pointer and movie compression. Completion timestamps match
`frames.csv`. The scorer rejects missing records. The extra GPU pass and
native recording can affect cadence, so compare like-for-like runs.

- `native.csv` matches every presentation to its capture. Exact means
  equality of all three colour channels. The minute mean weights by hold
  duration. Each increase in summed absolute RGB error on a 64×64 tile
  counts once, including partial boundary tiles. The comparison skips tiles
  changed in any intervening capture, even if the tile later changed back.
  The resolution check uses the host's codec dimensions for the whole
  session, including startup and frames that did not reach the viewer.
- `score.json` under `native.events` reports the first time the held
  display equals the final source for the focus rectangle, all text and
  the viewport separately. A null means no match in the stated window.
  The all-text mask covers source edges with a channel range of at least
  32 in a 3×3 neighbourhood plus two pixels. It includes sharp UI rules.
  On the colour bars it covers the timecode. The opening desktop is
  sampled through 2 s, the final key until scrolling, the stopped scroll
  from 21 to 23 s, and each swap for 2.8 s from the detected replacement.
  Key rows time the first matching or newer typing capture from key send.
  Coalesced keys can share an echo. Only exact focus at the first echo
  contributes to `exact_first_echoes`.
- Each event saves paired native PNGs at the end of the window. The
  `crop_xywh` field locates them. RGB PSNR uses all crop channels with
  peak 255 and reports `"inf"` for identity. Edge retention projects
  horizontal and vertical RGB differences onto the corresponding source
  differences of length ≥32, clips credit to [0,1] per edge and weights
  by squared source contrast. Idle kbps averages seconds 55–60.
- The five timed [profiles](../../../docs/harness.md#networks)
  use the workload epoch for transitions in the simulator. The relay
  logs the warm-up offset. Older cellular profiles retain their original
  first-media clock. Path changes model link conditions on fixed sockets.

For offline scoring use `SCORE=0` during capture, then run
`target/score-env/bin/python clients/apple/emulation/score.py RUN`. Restore any
archived `*.bgra.zst` and `source.raw.zst` files with `zstd -dk` first.
Run the metric tests with
`target/score-env/bin/python -m unittest discover -s clients/apple -p test_native.py`.

## Longer runs

The strict numeric comparison in `gate.py` uses the matching key in
`baseline.json`. The nine original profiles including wifi-start come
from the deployed QUAL1b `out/runs/qual1b/final` scores. The seam numbers
use the last source and composite held before second 2 from those same
native recordings. The fitted LTE, handoff and relay transition checks
also enforce the applicable quality targets.
The direct RTT check is a proxy for recovery. This mixed minute does
not measure game mode. Run `python3 clients/apple/emulation/gate.py RUN`
to repeat a comparison from a saved score. Preserve the run directory
name, including the seed. A miss has a penalty beyond its scoring window.
Small timing variation can fail the gate. Inspect the raw numbers and
retain failed runs. Never regenerate the baseline from a candidate.

### Seams, drag and contention

For each 64 px segment on a tile boundary, subtract the signed source RGB
step from the displayed step. Use positions with a source step of at most
four levels in every channel. Require 32 valid positions. Average the
residual for each channel and take the largest absolute channel mean.
`seams.p95` is the 95th percentile across both orientations. `mixed`
counts segments with an entirely exact edge on just one side. Video codec
blocks can also cause discontinuities, so inspect both numbers and the
paired images. `drag_corner_px` tracks the notebook's top left corner
against simultaneous source frames from 23.4–27.95 s in native pixels,
quantized to four pixels. Pointer-to-finger error is measured separately.

Run the stress case alone with `BUSY=1 OUT=out/runs/my-load/busy-1 clients/apple/emulate.sh cell-fit80 studio`.
It opens on dark folds, smooth ramps and a stock photo. During interaction
the owned fixture composites a 30 Hz movie and scrolling article on the
right. From seconds 4–52 a low-priority Clang build uses one job per
logical CPU and Metal repeatedly blurs two 4K textures. See `compile.json`
and `host.out`. No unrelated window is sampled. Compare movie changes in
the source and receiver over the five typing seconds. Key timing requires
damage on the typing line. The busy gate checks for actual competing
work, reduced but nonzero background updates, pointer tracking, exact
echoes, focus settle, pacing and the pre-fix wallpaper p95 ceiling
(7.1086 RGB levels from `qual1c/control/busy-1`).

For a separate mixed-app trial, run
`DESKTOP_SOURCE=1 clients/apple/emulate.sh wifi-start studio`. Its editor,
browser and overview are a 960 × 540 point mock desktop at 2× inside
the owned window. It has different crop positions and no QUAL0 baseline.

## Device recordings and replay

The iOS device app creates `Documents/<session UUID>/` after connecting.
`frames.csv` has one row per presentation using the existing viewer schema.
`network.csv` samples elapsed milliseconds, RTT in nanoseconds, received
bits per second, loss in basis points, route, interface names and path
status about four times per second, and `main_late_ms`: the worst lateness of a
100 ms main-thread timer since the previous row. `touch_late_ms` is the worst
delay of a touch sample since the previous row, time only. Together they tell
a busy main thread from touches the system delivered late. Nothing is ever
recorded of the picture or the sound. The host keeps its own logs. The device
excludes the session folder from backups.

With an authorized reachable device, retrieve Documents locally using
`xcrun devicectl device copy from --device DEVICE --domain-type appDataContainer --domain-identifier in.kix.laminar.live --source Documents --destination LOCAL_DIRECTORY`.
Run `python3 clients/apple/replay.py LOCAL_DIRECTORY/UUID/network.csv` from the
repository root, then `clients/apple/emulate.sh replay studio`. The generated
`tests/profiles/replay.toml` is ignored by Git and contains no interface names,
session identifiers, pictures or input. The relay models half the RTT
each way, observed loss and the last busy receive rate through idle.
An offline interval drops packets. Changes of route or interface clear
the queue, ordinary samples retain it. The trace starts at first media.
Receive rate is a lower bound on capacity and does not measure uplink
capacity or remove queueing from RTT. Replay approximates these conditions
on loopback with the same workload and never replays screen content.
