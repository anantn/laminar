"""Score actual cropped simulator frames, with the source sampled on the same uptime clock."""

import csv
import json
import re
import sys
from pathlib import Path

import av
import cv2 as cv
import numpy as np

cv.setNumThreads(1)
root = Path(sys.argv[1])
idle = (root / "idle-minute").exists()
busy = (root / "busy").exists()
typing = 30 if idle else 11
scroll = typing + 5
motion = ((35, 40), (49, 53)) if idle else ((16, 21), (23, 28), (37, 52))
epoch = float((root / "epoch").read_text())
log = (root / "client.log").read_text()
sync = float(re.search(r"sync5 ([\d.]+)", log)[1]) - epoch
fingers = np.array(re.findall(r"finger5 ([\d.]+) (\d+) (\d+)", log), float).reshape(-1, 3)
fingers[:, 0] -= epoch
keys = np.array(re.findall(r"key5 ([\d.]+)", log), float) - epoch
frames = np.loadtxt(root / "frames.csv", delimiter=",")
capture = frames[:, 3] / 1e9 - epoch
shown = frames[:, 11] / 1e9 - epoch
source = np.memmap(
    root / "source.raw", mode="r", dtype=[("ns", "<u8"), ("img", "u1", (270, 480, 4))]
)
ts = source["ns"] / 1e9 - epoch
assert ts[0] < 0 and ts[-1] > 51 and len(keys) >= 34, (ts[0], ts[-1], len(keys))


def ssim(a, b):
    a, b = [cv.cvtColor(x, cv.COLOR_BGR2GRAY).astype(np.float32) for x in (a, b)]

    def blur(x):
        return cv.GaussianBlur(x, (11, 11), 1.5)

    x, y = blur(a), blur(b)
    xx, yy, xy = x * x, y * y, x * y
    return float(
        np.mean(
            ((2 * xy + 6.5025) * (2 * (blur(a * b) - xy) + 58.5225))
            / ((xx + yy + 6.5025) * (blur(a * a + b * b) - xx - yy + 58.5225))
        )
    )


def stats(values):
    if not len(values):
        return None
    return [round(float(v), 2) for v in np.percentile(values, [50, 95, 100])]


def at(t):
    return source["img"][max(0, ts.searchsorted(t, "right") - 1), :, :, :3]


movie = av.open(str(root / "simulator.mov"))
movie.streams.video[0].codec_context.thread_type = "AUTO"
side = av.open(str(root / "side-by-side.mp4"), "w")
out = side.add_stream("libx264", rate=60, options={"crf": "16", "preset": "veryfast"})
out.codec_context.width, out.codec_context.height, out.codec_context.pix_fmt = 960, 270, "yuv420p"
start = None
errors = [[], []]
ghosts = misses = samples = 0
rows = []
drag = []


def corner(img):
    # Largest light rectangle is the notebook. The right rail contains
    # other windows under load. Both left and top remain visible.
    mask = cv.inRange(img[:, :365], (210, 210, 210), (255, 255, 255))
    contours = cv.findContours(mask, cv.RETR_EXTERNAL, cv.CHAIN_APPROX_SIMPLE)[0]
    if contours:
        x, y, w, h = cv.boundingRect(max(contours, key=cv.contourArea))
        if w >= 70 and h >= 60:
            return np.array([x, y]) * 4

# Emit a constant-rate comparison. While the viewer holds a stale
# frame, the source on the left must keep moving.
pts = 0
held = None


def show_until(end):
    global pts
    while held is not None and pts < min(3600, end * 60):
        v = av.VideoFrame.from_ndarray(np.hstack((at(pts / 60), held)), format="bgr24")
        v.pts = pts
        side.mux(out.encode(v))
        pts += 1


for f in movie.decode(video=0):
    if start is None:
        im = f.to_ndarray(format="bgr24")
        mask = cv.inRange(im, (200, 200, 0), (255, 255, 65))
        if cv.countNonZero(mask) < im.size / 30:
            continue
        x, y, w, h = cv.boundingRect(
            max(
                cv.findContours(mask, cv.RETR_EXTERNAL, cv.CHAIN_APPROX_SIMPLE)[0],
                key=cv.contourArea,
            )
        )
        assert abs(w / h - 16 / 9) < 0.03, (x, y, w, h)
        start = f.time - sync
        print("sync", start, x, y, w, h, flush=True)
    t = f.time - start
    show_until(t)
    if t >= 60:
        break
    im = f.to_ndarray(format="bgr24")
    displayed = cv.resize(im[y : y + h, x : x + w], (480, 270), interpolation=cv.INTER_AREA)
    held = displayed
    if t < 0.3:
        continue
    ref = at(t)
    i = max(0, shown.searchsorted(t, "right") - 1)
    quality = ssim(ref, displayed)
    matched = ssim(at(capture[i] + 0.000001), displayed)
    error = None
    count = 0
    if not idle and (2.1 < t < 10 or 23.1 < t < 28):
        mask = cv.inRange(displayed, (145, 0, 145), (255, 105, 255))
        if busy:
            # The mandelbrot clip also contains saturated magenta. The
            # pointer travels only to x=1390 plus its 20 px radius.
            mask[:63, 368:] = 0
        _, _, boxes, centers = cv.connectedComponentsWithStats(mask)
        centers = centers[1:][boxes[1:, 4] >= 10]
        count = len(centers)
        samples += 1
        ghosts += int(count > 1)
        misses += int(not count)
        if count:
            p = fingers[max(0, fingers[:, 0].searchsorted(t, "right") - 1), 1:]
            error = float(np.min(np.linalg.norm((centers + 0.5) * 4 - p, axis=1)))
            errors[int(6 <= t < 10)].append(error)
    if not idle and 23.4 <= t < 27.95:
        live, visible = corner(ref), corner(displayed)
        if live is not None and visible is not None:
            drag.append(np.linalg.norm(live-visible))
    rows.append((t, quality, matched, capture[i], count, error))
show_until(60)
side.mux(out.encode())
side.close()
# simctl uses variable frame rate. Static scans hold the preceding picture.
assert rows and rows[-1][0] > 51 and movie.duration / 1e6 - start > 59, "Incomplete recording"
movie.close()
with (root / "quality.csv").open("w") as file:
    writer = csv.writer(file)
    writer.writerow(["seconds", "ssim", "matched_ssim", "capture", "cursors", "error_px"])
    writer.writerows(rows)
t, q, m, *_ = np.array(rows, float).T
swaps = []
swap_changes = []
for point in ((40, 43, 46) if idle else (28, 31, 34)):
    # First source replacement, then two consecutive displayed samples over threshold.
    change = next(
        v for v in ts if point - 0.03 < v < point + 0.5 and ssim(at(point - 0.15), at(v)) < 0.7
    )

    swap_changes.append(change)

    def crossing(level, change=change):
        index = np.where(
            (t[:-1] >= change) & (t[:-1] < change + 2.8) & (q[:-1] >= level) & (q[1:] >= level)
        )[0]
        return round((t[index[0]] - change) * 1000) if index.size else None

    stable = q[t.searchsorted(change + 1, "right") - 1 : t.searchsorted(change + 2.8)]
    swaps.append(
        {
            "at": point,
            "coherent": crossing(0.70),
            "readable": crossing(0.90),
            "ssim": [
                round(float(q[t.searchsorted(change + s, "right") - 1]), 4)
                for s in (0.1, 0.3, 1, 2)
            ],
            "dip": round(float(max(np.maximum.accumulate(stable) - stable)), 4),
        }
    )
gaps = []
for a, b in motion:
    ids = np.where((capture >= a) & (capture < b) & (np.diff(capture, prepend=-1) != 0))[0]
    gaps.extend(np.diff(shown[ids]) * 1000)
gaps = np.array(gaps)
# Only key events are dispatched during typing. Pair by reliable order,
# then require a source change and presentation of that capture or newer.
# Count coalesced echoes and missing dispatches explicitly.
events = [
    int(k) * 1e-9 - epoch
    for k in re.findall(r"^dispatch,(\d+)", (root / "host.err").read_text(), re.MULTILINE)
]
dispatch = [v for v in events if typing < v < scroll + 0.5]
assert len(dispatch) == len(keys), (len(dispatch), len(keys))
changes = np.array(
    [
        ts[i]
        for i in range(1, len(ts))
        if typing < ts[i] < scroll and not np.array_equal(source["img"][i], source["img"][i - 1])
    ]
)
latencies = []
echoes = set()
for key, received in zip(keys, dispatch):
    change = changes.searchsorted(received)
    if change >= len(changes):
        continue
    ids = np.where((capture >= changes[change] - 1e-6) & (capture < scroll))[0]
    if len(ids):
        echoes.add(ids[0])
        latencies.append(1000 * (shown[ids[0]] - key))
# Delivered outer traffic. Align relay time zero to its first media transmission.
wire = np.array(
    re.findall(r"^(\d+) down .*wire=(\d+)", (root / "relay.log").read_text(), re.MULTILINE), float
)
first = float(re.search(r"first capture (\d+)", (root / "host.err").read_text())[1]) / 1e9 - epoch
bins = np.diff(np.interp(np.arange(61), wire[:, 0] * 0.001 + first, wire[:, 1])) * 8e-6


def delivery(kind):
    pattern = rf"{kind} (\d+) ([\d.]+)"
    sent = {n: float(t) for n, t in re.findall(pattern, log)}
    applied = re.findall(pattern, (root / "host.err").read_text())
    return stats([1000 * (float(t) - sent[n]) for n, t in applied if n in sent])


result = {
    "drag_corner_px": stats(drag),
    "drag_samples": len(drag),
    "motion_delivery_ms": delivery("motion6"),
    "scroll_delivery_ms": delivery("scroll6"),
    "decode_to_gpu_ms": stats((frames[:, 11] - frames[:, 5]) * 1e-6),
    "decode_ms": stats((frames[:, 5] - frames[:, 4]) * 1e-6),
    "median_mbps": round(float(np.median(bins)), 4),
    "gap_sd_ms": round(float(np.std(gaps)), 2),
    "ghosts": ghosts,
    "missing": misses,
    "pointer_samples": samples,
    "direct_px": stats(errors[0]),
    "pad_px": stats(errors[1]),
    "gap_ms": stats(gaps),
    "stalls": int(sum(gaps > 250)),
    "excess_ms": round(np.maximum(0, gaps - 250).sum()),
    "typing_ms": stats(latencies),
    "keys_measured": len(latencies),
    "keys_sent": len(keys),
    "distinct_echoes": len(echoes),
    "swaps": swaps,
    "mean_mbps": round(float(bins.mean()), 4),
    "ssim": round(float(q.mean()), 4),
    "matched": round(float(m.mean()), 4),
    "per_second": bins.round(4).tolist(),
}
# Old recordings without either native stream still support the original metrics.
if any(root.glob("*.bgra*")):
    import native

    result["native"] = native.score(
        root, epoch, source["ns"], frames, keys, dispatch, swap_changes, idle
    )
    if busy:
        # Changing background frames cannot count as typing echoes.
        hits = [k["echo_ms"] for k in result["native"]["keys"] if k["echo_ms"] is not None]
        result["keys_measured"] = len(hits)
        result["typing_ms"] = stats(hits)
    result["idle_kbps"] = round(float(bins[55:60].mean() * 1000), 3)
(root / "score.json").write_text(json.dumps(result, indent=2) + "\n")
print(result)
