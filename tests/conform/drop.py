#!/usr/bin/env python3
"""Drops files on the viewer the way a file manager does (XDND 5), with the
viewer on one private X display and its host on another. A window on the host's
display takes the click and the paste, as a file manager there would.
Never for a person's own display.
    drop.py VIEWER-DISPLAY HOST-DISPLAY FOLDER X,Y FILE...
    drop.py - HOST-DISPLAY FOLDER          (somebody else drops, elsewhere)
With NOTHING=1 it passes if the host gets no click and no paste within 2 s.
X,Y is where to drop, on the viewer's display. What was pasted is copied to
FOLDER, which must not exist. Prints what happened on the host, in order."""
import ctypes
import os
import pathlib
import shutil
import subprocess
import sys
import time
import urllib.parse
from ctypes import POINTER, Structure, c_char_p, c_int, c_long, c_uint, c_ulong, c_void_p

x, t = (ctypes.CDLL(f"lib{n}.so.6") for n in ("X11", "Xtst"))
x.XOpenDisplay.restype = c_void_p
for f in (x.XDefaultRootWindow, x.XInternAtom, x.XCreateSimpleWindow, x.XCreateFontCursor):
    f.restype = c_ulong


class Head(Structure):
    _fields_ = [("type", c_int), ("serial", c_ulong), ("sent", c_int), ("display", c_void_p)]


class Message(Head):
    _fields_ = [("window", c_ulong), ("kind", c_ulong), ("format", c_int), ("data", c_long * 5)]


class Request(Head):
    _fields_ = [(n, c_ulong) for n in ("owner", "asker", "selection", "target", "property", "time")]


class Notify(Head):
    _fields_ = [(n, c_ulong) for n in ("asker", "selection", "target", "property", "time")]


class Input(Head):  # Keys and buttons
    _fields_ = [(n, c_ulong) for n in ("window", "root", "child", "time")] + [
        (n, c_int) for n in ("x", "y", "x_root", "y_root")] + [("state", c_uint), ("code", c_uint), ("same", c_int)]


class Event(ctypes.Union):
    _fields_ = [("head", Head), ("message", Message), ("request", Request), ("input", Input), ("pad", c_long * 24)]


KEY, BUTTON, SELECTION_REQUEST, SELECTION_NOTIFY, CLIENT = 2, 4, 30, 31, 33
local = sys.argv[1] != "-"
there = c_void_p(x.XOpenDisplay(sys.argv[2].encode()))
here = c_void_p(x.XOpenDisplay(sys.argv[1].encode())) if local else there
into, files = pathlib.Path(sys.argv[3]), sys.argv[5:]
px, py = map(int, sys.argv[4].split(",")) if local else (0, 0)
if not here or not there:
    sys.exit("no display")
into.mkdir()
begun = time.monotonic()


def say(*words):
    print(f"{(time.monotonic() - begun) * 1000:6.0f} ms ", *words, flush=True)


def atom(name):
    return x.XInternAtom(here, name.encode(), 0)


def window(d, size):
    root = c_ulong(x.XDefaultRootWindow(d))
    return x.XCreateSimpleWindow(d, root, 0, 0, *size, 0, c_ulong(0), c_ulong(0))


def events(d):
    e = Event()
    while x.XPending(d):
        x.XNextEvent(d, ctypes.byref(e))
        yield e


def aware():
    """The viewer's window: the topmost that says it takes drops."""
    root, parent, kids, n = c_ulong(), c_ulong(), POINTER(c_ulong)(), c_uint()
    x.XQueryTree(here, c_ulong(x.XDefaultRootWindow(here)), *map(ctypes.byref, (root, parent, kids, n)))
    for i in reversed(range(n.value)):
        kind, form, count, left, data = c_ulong(), c_int(), c_ulong(), c_ulong(), c_char_p()
        x.XGetWindowProperty(here, c_ulong(kids[i]), c_ulong(atom("XdndAware")), c_long(0), c_long(1), 0, c_ulong(0),
                             *map(ctypes.byref, (kind, form, count, left, data)))
        if count.value:
            return kids[i]
    sys.exit("no window there takes drops")


# The host's side: a window over the whole display that pastes at Ctrl+V. It gets
# the keyboard a while after a click, as on a desktop whose window manager and
# programs are busy. Until then another program has it.
SLOW = .1
# With a cursor of its own, or it would look like a game that hides it.
sink = window(there, (4000, 4000))
x.XDefineCursor(there, c_ulong(sink), c_ulong(x.XCreateFontCursor(there, 68)))
x.XSelectInput(there, c_ulong(sink), c_long(1 | 4))  # KeyPress, ButtonPress
x.XMapRaised(there, c_ulong(sink))
x.XSync(there, 0)
other = window(there, (1, 1))
x.XSelectInput(there, c_ulong(other), c_long(1))
x.XMapWindow(there, c_ulong(other))
x.XSync(there, 0)
time.sleep(.2)
x.XSetInputFocus(there, c_ulong(other), 1, c_ulong(0))
x.XSync(there, 0)
v = x.XKeysymToKeycode(there, c_ulong(ord("v")))

# The viewer's side: a program from which files are dragged.
source, viewer = (window(here, (1, 1)), aware()) if local else (0, 0)
uris = b"".join(b"file://" + urllib.parse.quote(os.path.abspath(f)).encode() + b"\r\n" for f in files)
if local:
    x.XSetSelectionOwner(here, c_ulong(atom("XdndSelection")), c_ulong(source), c_ulong(0))
    t.XTestFakeMotionEvent(here, -1, px, py, c_ulong(0))


def tell(kind, *data):
    e = Event()
    e.message = Message(CLIENT, 0, 1, here, viewer, atom(kind), 32, (c_long * 5)(source, *data))
    x.XSendEvent(here, c_ulong(viewer), 0, c_long(0), ctypes.byref(e))
    x.XFlush(here)


if local:
    tell("XdndEnter", 5 << 24, atom("text/uri-list"), 0, 0)
    tell("XdndPosition", 0, px << 16 | py, 0, atom("XdndActionCopy"))
    say("dragged over the viewer")
paste = clicked = None
clicks = 0
while time.monotonic() - begun < 90:
    for e in events(here) if local else ():
        if e.head.type == CLIENT and e.message.kind == atom("XdndStatus"):
            if not e.message.data[1] & 1:
                sys.exit("the viewer doesn't take it")
            tell("XdndDrop", 0, 0, 0, 0)
            say("dropped")
        elif e.head.type == CLIENT and e.message.kind == atom("XdndFinished"):
            say("the viewer has the names" if e.message.data[1] & 1 else "the viewer refused them")
        elif e.head.type == SELECTION_REQUEST:
            r = e.request
            x.XChangeProperty(here, c_ulong(r.asker), c_ulong(r.property), c_ulong(r.target), 8, 0, uris, len(uris))
            a = Event()
            back = ctypes.cast(ctypes.byref(a), POINTER(Notify)).contents
            back.type, back.display = SELECTION_NOTIFY, here
            back.asker, back.selection, back.target = r.asker, r.selection, r.target
            back.property, back.time = r.property, r.time
            x.XSendEvent(here, c_ulong(r.asker), 0, c_long(0), ctypes.byref(a))
            x.XFlush(here)
    for e in events(there):
        if e.head.type == BUTTON:
            clicks += 1
            say(f"host: click {e.input.code} at {e.input.x_root},{e.input.y_root}")
            clicked = time.monotonic()
        elif e.head.type == KEY and e.input.window == other:
            if e.input.code == v:
                say("host: paste pressed")
                sys.exit("pasted into the program that was in front before")
        elif e.head.type == KEY and e.input.code == v and e.input.state & 4:
            say("host: paste pressed")
            if paste:
                sys.exit("pasted twice")
            paste = subprocess.Popen(["xclip", "-selection", "clipboard", "-t", "text/uri-list", "-o"],
                                     env={**os.environ, "DISPLAY": sys.argv[2]}, stdout=subprocess.PIPE)
    if "NOTHING" in os.environ and (clicks or time.monotonic() - begun > 2):
        sys.exit("a click where there was nothing to drop on" if clicks else 0)
    if clicked and time.monotonic() - clicked > SLOW:
        clicked = None
        x.XSetInputFocus(there, c_ulong(sink), 1, c_ulong(0))
        x.XFlush(there)
    if paste and paste.poll() is not None:
        got = [urllib.parse.unquote(u[7:]) for u in paste.stdout.read().decode().split() if u.startswith("file://")]
        for g in map(pathlib.Path, got):
            (shutil.copytree if g.is_dir() else shutil.copy)(g, into / g.name)
        say(f"host: {len(got)} pasted")
        # A second paste or click would come right after.
        time.sleep(1)
        extra = [e.head.type for e in events(there) if e.head.type in (KEY, BUTTON)]
        sys.exit("more input came after the paste" if extra or clicks != 1 or not got else 0)
    time.sleep(.002)
sys.exit("nothing was pasted in 90 s")
