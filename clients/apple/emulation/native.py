"""Native pre-encode and Metal-composited RGB, without the local cursor."""

import csv
import json
import math
import re
from pathlib import Path
import tomllib

import cv2 as cv
import numpy as np

FRAME = np.dtype([("ns", "<u8"), ("img", "u1", (1080, 1920, 4))])
# x, y, width, height. The typing line, central code, central logs and
# notebook body are fixed in the scripted 1920 x 1080 window.
FOCUS = {
    "typing": (304, 368, 416, 48),
    "scroll": (96, 448, 512, 192),
    "terminal": (288, 448, 512, 192),
    "desktop": (608, 688, 704, 192),
    "wallpaper": (8, 8, 296, 96),
}


def crop(img, scene):
    x, y, w, h = FOCUS[scene]
    return img[y:y+h, x:x+w]


def text_quality(a, b):
    # Project each observed RGB step onto its reference edge. A blurred,
    # reversed or displaced edge loses credit. Overshoot cannot make up
    # for another missing edge. Exclude weak background gradients.
    total = retained = 0.0
    for axis in (0, 1):
        x = np.diff(a.astype(np.float32), axis=axis)
        y = np.diff(b.astype(np.float32), axis=axis)
        energy = (x * x).sum(axis=2)
        edges = energy >= 32**2
        total += float(energy[edges].sum(dtype=np.float64))
        retained += float(np.clip((x * y).sum(axis=2), 0, energy)[edges].sum(dtype=np.float64))
    mse = cv.norm(a, b, cv.NORM_L2SQR) / a.size
    return {
        "edge_retention": round(retained / total, 6) if total else None,
        "rgb_psnr_db": round(10 * math.log10(255**2 / mse), 3) if mse else "inf",
    }


def seams(ref, display):
    """Coherent error along 64-pixel boundaries, in 8-bit channel levels."""
    segments = []
    mixed = 0
    for a, b in ((ref, display), (ref.swapaxes(0, 1), display.swapaxes(0, 1))):
        for x in range(64, a.shape[1], 64):
            step = a[:, x].astype(np.int16) - a[:, x-1]
            observed = b[:, x].astype(np.int16) - b[:, x-1]
            # Mask natural high-contrast edges. Subtract the signed source
            # step before averaging so grain does not look like a tile seam.
            smooth = np.max(np.abs(step), axis=1) <= 4
            starts = np.arange(0, len(a), 64)
            counts = np.add.reduceat(smooth.astype(int), starts)
            valid = counts >= 32
            delta = np.add.reduceat((observed-step) * smooth[:, None], starts, axis=0)
            segments.extend(np.max(np.abs(delta[valid]), axis=1) / counts[valid])
            same = (a[:, x-1:x+1] == b[:, x-1:x+1]).all(axis=2)
            sides = np.logical_and.reduceat(same, starts, axis=0)
            mixed += int(np.count_nonzero(valid & (sides[:, 0] != sides[:, 1])))
    if not segments:
        return None
    return dict(edges=len(segments), mixed=mixed, mean=round(float(np.mean(segments)), 4),
                p95=round(float(np.percentile(segments, 95)), 4), peak=round(float(max(segments)), 4))


def tiles(diff):
    # Sum per-tile RGB absolute error. Include the partial last row.
    integral = cv.integral(diff, sdepth=cv.CV_32S)
    h, w = diff.shape[:2]
    corners = integral[np.ix_(np.r_[0:h:64, h], np.r_[0:w:64, w])]
    return np.diff(np.diff(corners, axis=0), axis=1).sum(axis=2)


def exact(diff):
    return cv.countNonZero(cv.inRange(diff, (0, 0, 0), (0, 0, 0))) / (diff.shape[0] * diff.shape[1])


def rgb(frame):
    return cv.cvtColor(frame, cv.COLOR_BGRA2BGR)


def audit_frames(root, src, dst, indices, shown, capture):
    """Never skip intervening source changes, even when a tile changes back."""
    old = -1
    checked = violations = 0
    previous = ref = None
    fractions = []
    with (root / "native.csv").open("w") as stream:
        writer = csv.writer(stream)
        writer.writerow(["shown_s", "capture_s", "exact_fraction", "static_tiles", "regressions"])
        for j, k in enumerate(indices):
            static = True
            for i in range(old + 1, k + 1):
                current = rgb(src[i])
                if ref is not None:
                    static = static & (tiles(cv.absdiff(current, ref)) == 0)
                ref = current
            old = k
            diff = cv.absdiff(ref, rgb(dst[j]))
            error = tiles(diff)
            n = bad = 0
            if previous is not None and 0 <= shown[j] < 60:
                n = int(np.broadcast_to(static, error.shape).sum())
                bad = int(np.count_nonzero(static & (error > previous)))
                checked += n
                violations += bad
            previous = error
            fractions.append(exact(diff))
            writer.writerow([shown[j], capture[j], fractions[-1], n, bad])
    return np.array(fractions), {"static_tile_checks": checked, "monotonicity_violations": violations}


def glyph_mask(ref, scene):
    # A conservative all-text proxy includes UI rules and other sharp edges.
    # Only the timecode contains text on the colour-bar replacement.
    if scene == "wallpaper":
        mask = np.zeros(ref.shape[:2], np.uint8)
        crop(mask, scene)[:] = 255
        return mask
    delta = cv.morphologyEx(ref, cv.MORPH_GRADIENT, np.ones((3, 3), np.uint8))
    edges = cv.bitwise_not(cv.inRange(delta, (0, 0, 0), (31, 31, 31)))
    return cv.dilate(edges, np.ones((5, 5), np.uint8))


def settle(root, name, scene, start, end, ref, dst, shown):
    """Compare the held display with the actual final target, even during stalls."""
    mask = glyph_mask(ref, scene)
    if not cv.countNonZero(mask):
        raise ValueError(f"No text for {name}")
    first = {"focus": None, "viewport": None, "text": None}
    for j in range(max(0, shown.searchsorted(start, "right") - 1), shown.searchsorted(end)):
        display = rgb(dst[j])
        diff = cv.absdiff(ref, display)
        equal = cv.inRange(diff, (0, 0, 0), (0, 0, 0))
        rates = {
            "focus": exact(crop(diff, scene)),
            "viewport": cv.countNonZero(equal) / equal.size,
            "text": cv.countNonZero(cv.bitwise_and(equal, mask)) / cv.countNonZero(mask),
        }
        for region, fraction in rates.items():
            if first[region] is None and fraction == 1:
                first[region] = round(1000 * max(0.0, float(shown[j]) - start), 2)
    if name == "desktop" and (root / "busy").exists():
        for label, img in [("source", ref), ("composite", display)]:
            cv.imwrite(str(root / f"bloom-{label}.png"), img)
    a, b = crop(ref, scene), crop(display, scene)
    for label, img in [("source", a), ("composite", b)]:
        if not cv.imwrite(str(root / f"{name}-{label}.png"), img):
            raise OSError("Could not write native crop")
    return {
        "start_s": round(float(start), 6),
        "window_ms": round(float(end - start) * 1000, 2),
        "time_to_exact_ms": first,
        "final_exact_fraction": rates,
        "crop_xywh": FOCUS[scene],
        "seams": seams(ref, display),
        **text_quality(a, b),
    }


def codec_stats(root, epoch):
    host = (root / "host.err").read_text()
    sizes = re.findall(r"^codec,\d+,(\d+),(\d+),", host, re.M)
    resolutions = sorted({f"{w}x{h}" for w, h in sizes})
    keyframes = []
    recoveries = []
    with (root / "ledger.csv").open() as file:
        for row in csv.reader(file):
            if row[0] == "frame" and int(row[5]):
                if not sizes:
                    raise ValueError("No resolution log for coded video")
                if row[4] in ("key", "recovery"):
                    times = keyframes if row[4] == "key" else recoveries
                    times.append(round(int(row[1]) / 1e9 - epoch, 6))
    return {
        "coded_resolutions": resolutions,
        "codec_attempts": len(sizes),
        "one_resolution": len(resolutions) <= 1,
        "keyframes_s": keyframes,
        "recoveries_s": recoveries,
    }


def handoff_recovery_ms(shown, capture):
    # Use the relay epoch and the actual end of the scheduled blackout.
    profile = Path(__file__).resolve().parents[3] / "tests/profiles/handoff.toml"
    restored = tomllib.loads(profile.read_text())["down"]["outages"][0]["end_ms"] / 1000
    fresh = np.flatnonzero((capture >= restored) & (shown >= restored))
    return round(float(shown[fresh[0]] - restored) * 1000, 2) if fresh.size else None


def score(root, epoch, source_ns, frames, keys, dispatch, swaps, idle):
    if (root / "retina-desktop").exists():
        # Optional 2x fixture has its editor on the right and menu along the top.
        FOCUS.update(typing=(652, 270, 574, 52), scroll=(660, 450, 720, 200),
                     terminal=(980, 300, 650, 180), wallpaper=(0, 0, 800, 44))
    src = np.memmap(root / "source.bgra", dtype=FRAME, mode="r")
    dst = np.memmap(root / "composite.bgra", dtype=FRAME, mode="r")
    if not (np.array_equal(src["ns"], source_ns) and np.array_equal(dst["ns"], frames[:, 11])):
        raise ValueError("Incomplete or misaligned native recordings")
    ts = src["ns"] / 1e9 - epoch
    shown = dst["ns"] / 1e9 - epoch
    capture = frames[:, 3] / 1e9 - epoch
    indices = src["ns"].searchsorted(frames[:, 3])
    if (
        indices.max() >= len(src)
        or not np.array_equal(src["ns"][indices], frames[:, 3])
        or any(np.any(np.diff(t) < 0) for t in (ts, shown, capture))
    ):
        raise ValueError("Native capture timestamps out of order or absent")
    src, dst = src["img"], dst["img"]
    fractions, result = audit_frames(root, src, dst, indices, shown, capture)
    # Integrate over wall time, including frames held without a redraw.
    durations = np.diff(np.clip(np.r_[shown, 60], 0, 60))
    result["matched_exact_fraction"] = float(np.average(fractions, weights=durations))
    result.update(codec_stats(root, epoch))
    if (root / "busy").exists():
        log = (root / "host.out").read_text()
        def changes_per_second(images, times):
            # Measure the movie interior independently of the scrolling page.
            samples = [images[i, 20:230:4, 1500:1900:4, :3] for i in
                       np.flatnonzero((times >= 11) & (times < 16))]
            return sum(cv.norm(a, b, cv.NORM_L1) / a.size > 1
                       for a, b in zip(samples, samples[1:])) / 5
        build = root / "compile.json"
        counts = json.loads(build.read_text())["units"] if build.exists() else []
        result["busy"] = dict(
            cpu_workers=sum(n > 0 for n in counts) if counts else int(re.search(r"Competing CPU workers (\d+)", log)[1]),
            compiled_units=sum(counts),
            gpu_passes=int(re.search(r"Competing GPU passes (\d+)", log)[1]),
            source_fps=changes_per_second(src, ts),
            background_fps=changes_per_second(dst, shown),
        )
    profile = (root / "relay.log").read_text().splitlines()[0].split()[1]
    if profile == "handoff":
        result["handoff_recovery_ms"] = handoff_recovery_ms(shown, capture)
        # Preserve the original full gap for comparison with archived runs.
        # Count only new captures. Refining an old capture does not end a freeze.
        updates = shown[np.diff(capture, prepend=-np.inf) > 0]
        gaps = np.diff(updates)[(updates[:-1] < 21) & (updates[1:] >= 17.5)]
        result["handoff_gap_ms"] = round(float(gaps.max() * 1000), 2) if gaps.size else None
    if profile == "derp-to-direct":
        # Separate link recovery from picture recovery. A low RTT does not
        # itself demonstrate LAN quality.
        direct = np.flatnonzero((capture >= 15) & (frames[:, 7] > 0) & (frames[:, 7] < 20e6))
        result["direct_rtt_below_20_ms_after_ms"] = (
            round(float(shown[direct[0]] - 15) * 1000, 2) if direct.size else None
        )
    typing = 30 if idle else 11
    scroll = typing + 5
    stop = scroll + 5
    changes = [
        i for i in np.flatnonzero((ts > typing) & (ts < scroll))
        if not np.array_equal(
            crop(src[i], "typing")[:, :, :3], crop(src[i - 1], "typing")[:, :, :3]
        )
    ]
    # Pair by dispatch order as in the legacy scorer. A later key can
    # supersede a missing echo, but a scroll may not stand in for a key.
    echoes = []
    for key, received in zip(keys, dispatch):
        index = next((i for i in changes if ts[i] >= received), None)
        hit = {"key_s": float(key), "echo_ms": None, "focus_ms": None, "viewport_ms": None}
        if index is not None:
            for j in np.flatnonzero((indices >= index) & (capture < scroll)):
                dt = round(float(shown[j] - key) * 1000, 2)
                if hit["echo_ms"] is None:
                    hit["echo_ms"] = dt
                if hit["focus_ms"] is None and np.array_equal(
                    crop(src[indices[j]], "typing")[:, :, :3], crop(dst[j], "typing")[:, :, :3]
                ):
                    hit["focus_ms"] = dt
                if fractions[j] == 1:
                    hit["viewport_ms"] = dt
                    break
        echoes.append(hit)
    result["keys"] = echoes
    result["exact_first_echoes"] = sum(
        e["echo_ms"] is not None and e["echo_ms"] == e["focus_ms"] for e in echoes
    )
    events = {}

    def event(name, scene, start, end):
        ref = rgb(src[ts.searchsorted(end) - 1])
        events[name] = settle(root, name, scene, start, end, ref, dst, shown)

    event("desktop", "desktop", 0, 2)
    event("typing", "typing", keys[-1], scroll)
    # The idle script swaps as soon as the scroll stops, so its window
    # can be just one frame or absent entirely.
    if not idle or swaps[0] > stop:
        event("scroll", "scroll", stop, swaps[0] if idle else 23)
    for i, (start, scene) in enumerate(zip(swaps, ("terminal", "wallpaper", "terminal"))):
        event(f"swap{i+1}", scene, start, start + 2.8)
    result["events"] = events
    return result
