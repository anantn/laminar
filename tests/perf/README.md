# What a change does to the stream

One command compares two builds and writes what got better or worse. It needs no second computer, no screen and no graphics card, and GitHub runs it on every pull request.

```sh
tests/perf/perf.py              # your files as they are now, against where you left main
tests/perf/perf.py OLD NEW      # any two commits that build
tests/perf/size.py linux-host OLD NEW
```

On Linux install OpenH264 first (`libopenh264-7` on Ubuntu 24.04). A Mac uses Apple's encoder. Compare numbers of one run only, never those of a Mac with those of Linux.

For a pull request, GitHub measures the size of each Apple app only when a file used to build or measure it changes, including the shared core. On `main` it measures them only in a manual run, which measures all three. A push to `main` that changes only documentation measures nothing.

The results are on the run's summary page. GitHub comments on a pull request only when something got worse.

## How it measures

Both builds run the real engine on both sides: what changed on the screen, exact text, letters, video, rate, repair. The pictures are really coded and decoded, on Linux by the host's own H.264 for computers without a graphics card. The network and the clock are simulated, and so is the time that a graphics card takes for coding: a fixed one for each pixel, the same for both builds. That is why the same build gives the same numbers each time, also on a busy computer, and why small differences can be believed. The numbers compare two builds. They don't say how long something takes on your computer.

| Scene | What it is |
|---|---|
| typing | A sentence typed into an editor, then only the caret |
| pages | A new screen each second: text, text and pictures, a made-up photograph |
| scroll | Code scrolled with three flicks, then a rest |
| drag | A window of text carried over a photograph |
| video | 24 pictures a second with film grain and hard cuts, for a while with a small sign that moves over it |
| window | The video in a window beside text, then paused |
| game | A drive at 60 pictures a second |

Each goes over a cable (1 Gb/s), Wi-Fi with short stops and lost packets, and a link of 10 Mb/s with 40 ms there and back ([links](links)).

"On the viewer's screen" below means ready to be drawn there. A real screen adds its own delay.

| Reading | What it says |
|---|---|
| Typed letter until it can be read | From the picture with the letter until the letter there is close enough to the original to be read, half of them and the mean of the slowest 5% |
| New page until it is sharp | Until 98% of its squares are nearly right, or a second if it never gets there |
| Delay of a picture | From the capture to the viewer's screen, half of them and the mean of the slowest 5%. One that never came counts from when a newer one stood there |
| Pictures that arrive, longest stop | How even motion is |
| Looks | [SSIMULACRA2](https://github.com/cloudinary/ssimulacra2) against the original, in motion and at rest: 100 is the same picture, 80 is hard to tell apart side by side |
| Text at rest that is exact | The share of pixels without any difference |
| Data | What the host sends in all, with repairs, in motion, at its peak (a quarter of a second) and with a still screen |
| Work | Real time that the engine takes for a picture. The only number that depends on the computer, so only a fifth more or less counts |

## What counts

Each scene on each link is judged by itself. The smallest difference that counts stands beside each reading in [perf.py](perf.py), well above what chance does (`perf.py --spread`). The looks come first: less data doesn't make up for a worse picture, and more data is no fault when it buys a better one.

🔴 is a question to you, not a refusal: say in the pull request why it is worth it. The check only fails when something broke: a letter that never came, an old picture that stayed, a stop of a second, a crash.

## What it can't see

Capture, the graphics card's encoder, drawing on the viewer's screen, sound, and rare events on bad links. We measure those on real computers before a change goes out.
