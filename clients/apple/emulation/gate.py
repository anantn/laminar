"""Strict seed-matched comparison. Lower is better for each stored value."""
import json
import os
from pathlib import Path
import sys


def metrics(s):
    n = s["native"]
    times = {}
    for name in ("scroll", "swap1", "swap2", "swap3"):
        event = n["events"][name]
        for area in ("focus", "text", "viewport"):
            value = event["time_to_exact_ms"][area]
            times[f"{name}_{area}"] = 3000 if value is None else value
    for key in ("handoff_gap_ms", "direct_rtt_below_20_ms_after_ms"):
        if key in n:
            times[key] = 60000 if n[key] is None else n[key]
    return dict(**times, motion_p95=s["gap_ms"][1], longest=s["gap_ms"][2], stalls=s["stalls"],
                ghosts=s["ghosts"], missing=s["missing"], mean_mbps=s["mean_mbps"],
                median_mbps=s["median_mbps"], idle_kbps=s["idle_kbps"], typing_p95=s["typing_ms"][1],
                missed=36 - s["keys_measured"], inexact=36 - n["exact_first_echoes"],
                regressions=n["monotonicity_violations"], resolutions=len(n["coded_resolutions"]),
                keyframes=len(n["keyframes_s"]),
                seam_p95=(n["events"]["desktop"].get("seams") or {}).get("p95"),
                static_error=1 - n["events"]["desktop"]["final_exact_fraction"]["viewport"],
                swap_ms=max(v["coherent"] if v["coherent"] is not None else 2801 for v in s["swaps"]))


def regressions(s, baseline):
    current = metrics(s)
    if s["keys_sent"] != 36 or len(s["swaps"]) != 3 or current.keys() != baseline.keys():
        return ["incomplete or mismatched workload"]
    return [f"{k} {v} > {baseline[k]}" for k, v in current.items()
            if k != "resolutions" and (v is None or not 0 <= v <= baseline[k])]


def targets(s, run):
    current = metrics(s)
    limits = {}
    failures = []
    if run.startswith("cell-fit80-"):
        limits.update(mean_mbps=.40, median_mbps=.15, idle_kbps=10, static_error=0,
                      motion_p95=40, longest=250, typing_p95=150, missed=0, inexact=0,
                      scroll_focus=250, scroll_text=1000, swap_ms=200,
                      swap1_text=1500, swap2_text=1500, swap3_text=1500,
                      ghosts=0, regressions=0)
    if run.startswith("handoff-"):
        current["handoff_recovery_ms"] = s["native"].get("handoff_recovery_ms")
        limits.update(handoff_recovery_ms=500, keyframes=1)
    if run.startswith("derp-to-direct-"):
        limits.update(direct_rtt_below_20_ms_after_ms=1000)
    if run.startswith("busy-"):
        # The reference wallpaper sets the seam limit under load.
        limits.update(seam_p95=7.1086, longest=250, motion_p95=40, ghosts=0, missing=0,
                      missed=0, inexact=0, typing_p95=150, scroll_focus=250)
        b = s["native"]["busy"]
        if (b["cpu_workers"] < (os.cpu_count() or 2) or b.get("compiled_units", 0) < b["cpu_workers"]
                or b["gpu_passes"] < 100 or b["source_fps"] < 15):
            failures.append("insufficient competing work")
        if not 0 < b["background_fps"] < b["source_fps"]:
            failures.append("background frozen or unthrottled")
        if not s["pointer_samples"] or not s["drag_samples"] or s["direct_px"][1] > 40:
            failures.append("cursor tracking")
        if s["keys_sent"] != 36 or len(s["swaps"]) != 3:
            failures.append("incomplete workload")
    for k, bound in limits.items():
        if current.get(k) is None or not 0 <= current[k] <= bound:
            failures.append(f"{k} {current.get(k)} vs {bound}")
    if run.startswith(("cell-fit80-", "busy-")) and not current["resolutions"]:
        failures.append("missing coded resolution")
    return failures


if __name__ == "__main__":
    run = Path(sys.argv[1])
    score = json.loads((run / "score.json").read_text())
    baseline = json.loads(Path(__file__).with_name("baseline.json").read_text())
    replay = run / "replay"
    if replay.exists():
        profile, seed = replay.read_text().split()
        key = f"busy-{seed}" if "busy" in score.get("native", {}) else f"{profile}-{seed}"
    else:
        key = run.name  # Saved runs without replay metadata use the exact key.
    busy = key.startswith("busy-")
    if not busy and key not in baseline:
        sys.exit(f"No baseline for {key}. Available profile-seed pairs: {', '.join(baseline)}")
    worse = [] if busy else regressions(score, baseline[key])
    absolute = targets(score, key)
    print(run.name, "baseline", ", ".join(worse) or ("n/a" if busy else "PASS"),
          "targets", ", ".join(absolute) or "PASS", flush=True)
    sys.exit(bool(worse or absolute))
