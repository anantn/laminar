#!/usr/bin/env python3
"""Presses a key in the viewer on one private X display six times a second and
times until a window on the host's display gets it. Never for a person's own display.
    keys.py VIEWER-DISPLAY HOST-DISPLAY
Prints, for each: when it was pressed (ns since 1970) and the milliseconds,
or nan when it didn't come within two seconds."""
import ctypes
import ctypes.util
import sys
import time

x, t = (ctypes.CDLL(f"lib{n}.so.6") for n in ("X11", "Xtst"))
x.XOpenDisplay.restype = ctypes.c_void_p
x.XDefaultRootWindow.restype = ctypes.c_ulong
P = ctypes.c_void_p
here, there = (P(x.XOpenDisplay(n.encode())) for n in sys.argv[1:3])
if not here or not there:
    sys.exit("no display")
# The viewer's window gets the keys: the last that is mapped at the top.
root, parent, kids, n = ctypes.c_ulong(), ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint()
x.XQueryTree(here, ctypes.c_ulong(x.XDefaultRootWindow(here)), *map(ctypes.byref, (root, parent, kids, n)))
for i in range(n.value):
    name = ctypes.c_char_p()
    if x.XFetchName(here, ctypes.c_ulong(kids[i]), ctypes.byref(name)) and name.value:
        print("focus", name.value.decode(errors="replace"), file=sys.stderr)
        x.XSetInputFocus(here, ctypes.c_ulong(kids[i]), 1, ctypes.c_ulong(0))
x.XSync(here, 0)
code = x.XKeysymToKeycode(here, ctypes.c_ulong(ord("k")))
# A window of ours on the host's display takes what is typed there.
top = ctypes.c_ulong(x.XDefaultRootWindow(there))
x.XCreateSimpleWindow.restype = ctypes.c_ulong
ours = ctypes.c_ulong(x.XCreateSimpleWindow(there, top, 0, 0, 1, 1, 0, ctypes.c_ulong(0), ctypes.c_ulong(0)))
x.XSelectInput(there, ours, ctypes.c_long(1))  # KeyPressMask
x.XMapWindow(there, ours)
x.XSync(there, 0)
time.sleep(.2)
event = (ctypes.c_long * 24)()
KEY_PRESS = 2


def came():
    """Whether a key press has come."""
    found = False
    while x.XPending(there):
        x.XNextEvent(there, event)
        found |= ctypes.cast(event, ctypes.POINTER(ctypes.c_int))[0] == KEY_PRESS
    return found


while True:
    x.XSetInputFocus(there, ours, 1, ctypes.c_ulong(0))
    x.XSync(there, 0)
    came()
    wall, at = time.time_ns(), time.monotonic_ns()
    t.XTestFakeKeyEvent(here, code, 1, ctypes.c_ulong(0))
    x.XFlush(here)
    took = float("nan")
    while time.monotonic_ns() - at < 2_000_000_000:
        if came():
            took = (time.monotonic_ns() - at) / 1e6
            break
        time.sleep(.0003)
    print(wall, f"{took:.2f}", flush=True)
    time.sleep(.03)
    t.XTestFakeKeyEvent(here, code, 0, ctypes.c_ulong(0))
    x.XFlush(here)
    time.sleep(max(.05, .165 - (time.monotonic_ns() - at) / 1e9))
