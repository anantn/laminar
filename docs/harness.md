# The harness

It sends recorded screens through the real engine and a simulated network, and compares what the viewer would show with what the computer had on its screen, picture by picture. Nothing runs in real time: a virtual clock moves from one event to the next. So a run gives the same result again on the same kind of computer, and a slow computer only takes longer.

It is for work on the engine. For "did my change make anything worse", the [performance check](../tests/perf/README.md) is quicker and needs no recording. What neither sees: capture, the graphics card's time, a real radio, drawing on a real screen.

## Record a scene

A script plays the scene in Chromium. It needs Node, FFmpeg, and up to a few GB for each scene:

```sh
cargo build --release -p laminar-trace
(cd tests/scenes && npm ci && npx playwright install chromium)
node tests/scenes/record.mjs typing --size 1280x800@1 --out corpus/typing
```

## One run

```sh
cargo run --release -p laminar-harness --bin laminar-harness -- run \
  --engine laminar --source trace:corpus/typing --profile cell-fit --seed 1 \
  --duration-ms 10000 --no-video --out out/typing
```

`--out` must be a new folder. `report.html` in it shows the pictures side by side, with the numbers over time. `report.json` has the numbers. `matrix` takes several engines, sources, profiles and seeds, separated by commas, `compare` shows the difference between two results, and `render` makes the page again.

**On Linux and Windows** the harness has no video encoder. The engine then sends its exact squares only, and the run says so at its start. For the whole engine use a Mac, or the performance check, which brings its own encoder on Linux.

## Sources

- **Recorded:** `trace:FOLDER`. [record.mjs](../tests/scenes/record.mjs) plays a scripted page in Chromium and stores each changed frame without loss, with its time and the areas that changed. The recordings aren't in the repository. A new one shows the same scene, but fonts and Chromium's version change its pixels, so compare two builds on one recording, never two recordings.
- **Made up:** `KIND:WIDTHxHEIGHT:FPS`, such as `typing:640x360`. They are fields of coloured noise that need no file, for the harness's own tests ([source.rs](../tests/harness/src/source.rs)). No screen looks like that, so their numbers say nothing about real use.

| Scene | What happens |
|---|---|
| `idle` | A caret blinks and a spinner turns |
| `cursor-only` | The pointer moves over a still screen |
| `typing`, `typing-dark` | Code is typed into an editor |
| `terminal` | Coloured lines run through |
| `scroll-doc`, `scroll-code` | Slow and fast scrolling under a header that stays |
| `app-switch`, `window-move` | Windows change, are dragged and resized |
| `web-video`, `fullscreen-video-30`, `fullscreen-video-60` | A video in a page, and one that fills the screen |
| `mixed-work` | 90 seconds of chat, code, documents and video in turn |

## Networks

A profile in [tests/profiles](../tests/profiles) describes both directions: rate, delay, loss at random or in bursts, the length of the queue, pauses, a change of path, another connection on the same link, packets out of order or twice. [profile.rs](../tests/harness/src/profile.rs) has every field. The seed decides where chance falls. Each packet counts with its headers.

The numbers in the profiles are chosen to be hard in one way each. They aren't measurements of a network, unless the file says so.

## What it measures

| In `report.json` | Meaning |
|---|---|
| `settled_text_exactness` | Share of the text's pixels that are exactly right once the screen rests |
| `time_to_exact_ms` | How long that takes after the last change |
| `p95_timeliness_ms` | How old the picture on the viewer's screen is, for the slowest 5% |
| `freezes` | Pauses of the picture: how many, how long, their share of the time |
| `delivered_fraction`, `delivered_fps` | Pictures that arrived in time, of those there were |
| `psnr_db`, `ssim` | Likeness to the original |
| `outages`, `recovery_ms` | Time until the picture is current again after the link was away |
| `total_kbps` | Everything sent, with headers and repairs |

A result has a `pass` against [gates.toml](../tests/profiles/gates.toml). Those limits are goals that we set, not something a user would notice at exactly that value. A value that couldn't be measured is listed under `missing`.

Coding takes a fixed time for each pixel ([cost-model.toml](../tests/profiles/cost-model.toml)). That is an assumption, so delays compare two builds and don't predict a real one.

Besides `laminar` there are small engines that test the harness itself: `raw` sends plain pixels, `null` nothing, and `blur`, `freeze`, `fps5` or `delay-k` spoil the picture in a known way that the numbers have to show.
