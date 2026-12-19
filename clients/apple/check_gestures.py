"""Diff GestureRecorder output (all eight Action fields) for --touch-script."""
import difflib
import sys
import subprocess
import time
import select
import json
import plistlib
from pathlib import Path


def expected(direct):
    seq = 0
    lines = []

    def action(kind, x=0, y=0, phase=0, momentum=0, key=0, mods=0):
        nonlocal seq
        if kind in (1, 8):
            seq += 1
        lines.append(f"{kind} {x} {y} {phase} {momentum} {key} {mods} {0 if kind == 9 else seq}\n")

    def target(mods=0):
        if direct:
            action(8, 32768, 32768, mods=mods)

    def drag(button):
        action(6, key=button)
        if direct:
            action(8, 49151, 32768)
        else:
            action(1, 40)
        action(7, key=button)

    for kind in (2, 2, 5):  # jitter, snapped second tap, long press
        target()
        action(kind)
    if not direct:
        action(1, 40)
        action(2)  # tap-and-a-half, cancelled after movement
    target()
    drag(0)
    if not direct:  # two fingers move the view in touch
        drag(1)
    target()
    action(2, key=2)
    target()
    action(5)
    if not direct:
        action(3, phase=1)
        action(3, 24, phase=2)
        action(3, phase=4)
        action(3, 4, momentum=1)
        action(3, momentum=3)
    target(4)
    action(2, mods=4)
    for k in (115, 119):
        action(9, key=k, mods=8)
    for k in (55, 116, 117, 121):
        action(9, key=k)
    # Pinch and two fit toggles must not leak any actions.
    return lines


def held():
    return (["6 0 0 0 0 0 0 0\n", "1 40 0 0 0 0 0 1\n"]
            + [f"1 0 0 0 0 0 0 {i}\n" for i in range(2, 12)]
            + ["7 0 0 0 0 0 0 11\n"])


MODES = ("direct", "pad", "half", "hold")


def record(root):
    # The recorder only paints a grid and prints Actions. No desktop APIs.
    ctl = ["xcrun", "simctl"]
    devices = json.loads(subprocess.check_output(ctl + ["list", "devices", "available", "-j"]))["devices"]
    sim = next(d["udid"] for group in devices.values() for d in group if d["name"] == "iPhone Duo")
    bundle = "in.kix.laminar.net5"
    app = Path("target/live/iphonesimulator/Laminar.app").resolve()
    with (app / "Info.plist").open("rb") as stream:
        info = plistlib.load(stream)
    if info.get("LaminarEmulation") != "0" or info["CFBundleIdentifier"] != bundle:
        raise ValueError("Build the gesture fixture with ci.sh")
    subprocess.run(ctl + ["bootstatus", sim, "-b"], check=True)
    subprocess.run(ctl + ["install", sim, app], check=True)
    try:
        for mode in MODES:
            log = root / (mode + ".log")
            log.write_text("")
            with subprocess.Popen([root / "recorder"], stdout=subprocess.PIPE, text=True) as peer:
                try:
                    if not select.select([peer.stdout], [], [], 10)[0]:
                        raise TimeoutError("pairing")
                    pin = peer.stdout.readline().strip()
                    if not (len(pin) == 8 and pin.isdigit()):
                        raise ValueError("invalid pairing response")
                    subprocess.run(ctl + ["launch", f"--stderr={log}", sim, bundle, "--connect",
                                   "127.0.0.1:49861", "--code", pin, "--forget", "--touch-script",
                                   mode, "--display-test"], check=True)
                    for _ in range(200):
                        if "replay complete" in log.read_text():
                            break
                        time.sleep(.1)
                    else:
                        raise TimeoutError(log.read_text()[-500:])
                    time.sleep(.6)
                finally:
                    subprocess.run(ctl + ["terminate", sim, bundle])
                    peer.terminate()
                    (root / (mode + ".actual")).write_text(peer.communicate(timeout=5)[0])
    finally:
        subprocess.run(ctl + ["uninstall", sim, bundle], check=True)


if __name__ == "__main__":
    failed = False
    root = Path(sys.argv[1]).resolve()
    if "--run" in sys.argv:
        record(root)
    for mode in MODES:
        actual = (root / (mode + ".actual")).read_text().splitlines(True)
        golden = held() if mode == "hold" else expected(mode == "direct")
        (root / (mode + ".golden")).write_text("".join(golden))
        if actual != golden:
            failed = True
            print("".join(difflib.unified_diff(golden, actual, mode + ".golden", mode + ".actual")))
        else:
            print("PASS", mode, len(golden), "actions")
    sys.exit(int(failed))
