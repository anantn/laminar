"""Convert an iOS network.csv to a local relay profile. Never read frame or clip data."""
import csv
from pathlib import Path
import sys


def replay(rows):
    # Receive rate is a lower bound. Hold the last busy estimate through idle.
    changes, outages = [], []
    rate, last, route, offline = 1_500_000, -1, None, None
    for r in rows:
        t = int(r["elapsed_ms"])
        if t <= last or t > 0xffffffff:
            raise ValueError("invalid or unordered sample time")
        last = t
        if r["status"] != "satisfied":
            if offline is None:
                offline = t
            continue
        if offline is not None:
            outages.append((offline, t))
            offline = None
        if int(r["rtt_ns"]) <= 0:
            continue
        observed = int(r["rx_bps"])
        if observed > 100_000:
            rate = observed
        delay = round(int(r["rtt_ns"]) / 2_000_000)
        loss = min(1_000_000, max(0, int(r["loss_bp"]) * 100))
        new = (r["path"], r["interface"])
        params = f"rate_bps={rate}, delay_ms={delay}, loss={{ppm={loss}, mean_burst_ms=0}}"
        if new != route or params != changes[-1][1]:
            changes.append((t, params, new == route))
        route = new
    if not changes:
        raise ValueError("no connected RTT samples")
    if offline is not None:
        outages.append((offline, min(0xffffffff, last + 250)))
    initial = changes[0][1].replace(", delay", "\ndelay").replace(", loss", "\nloss")
    stages = [f"{{at_ms={t}, {v}, keep_queue={str(keep).lower()}}}" for t, v, keep in changes[1:]]
    drops = [f"{{start_ms={a}, end_ms={b}}}" for a, b in outages]
    path = stages[0] if stages else "false"
    body = f"""{initial}
queue_bytes=24000
wireguard=true
steps=[]
outage_mode="drop"
outages=[{', '.join(drops)}]
reorder_ppm=0
reorder_ms=0
duplicate_ppm=0
burst=false
trace=false
policer=false
cross=false
path_change={path}
additional_changes=[{', '.join(stages[1:])}]
"""
    return f"inject_p0=true\nstrict_priority=false\n[down]\n{body}\n[up]\n{body}"


if __name__ == "__main__":
    with open(sys.argv[1], newline="") as f:
        Path("tests/profiles/replay.toml").write_text(replay(csv.DictReader(f)))
