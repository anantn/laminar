// The desktop's windows after the screen took another size: inside it, and as they
// were once there is room again. Included by main.cpp.
//
// Window managers differ here. Some move windows that end up outside, some leave even
// maximised ones as they are. A window larger than the screen has its buttons out of
// reach, and a phone has nothing to drag it with.
#pragma once
#include <X11/Xatom.h>
#include <X11/Xutil.h>
#include <X11/extensions/shape.h>
#include <algorithm>
#include <vector>

struct Windows {
  using List = std::vector<unsigned long>;
  Display *d;
  Window root = DefaultRootWindow(d);
  struct Place { long x, y, w, h; };
  // On a window since the first change: the place and size it should
  // have, its size on the desktop's own screen or 0, whether its place is from there too, and
  // where it was last.
  enum { X, Y, W, H, HomeW, HomeH, Exact, LastX, LastY, LastW, LastH, All };
  Atom place = atom("_LAMINAR_PLACE");
  double drawn = 1; // how much larger programs drew before, against the desktop's own scale
  explicit Windows(Display *display) : d(display) {}

  Atom atom(const char *name) { return XInternAtom(d, name, False); }
  List list(Window w, Atom name, Atom type) {
    Atom got;
    int format;
    unsigned long n = 0, rest;
    unsigned char *p = nullptr;
    List v;
    if (!XGetWindowProperty(d, w, name, 0, 4096, False, type, &got, &format, &n, &rest, &p) && got == type && format == 32)
      v.assign(reinterpret_cast<unsigned long *>(p), reinterpret_cast<unsigned long *>(p) + n);
    if (p) XFree(p);
    return v;
  }
  void ask(Window w, const char *what, long a, long b, long c, long e = 0, long f = 0) {
    XEvent m{};
    m.xclient.type = ClientMessage, m.xclient.window = w, m.xclient.message_type = atom(what), m.xclient.format = 32;
    long all[] = {a, b, c, e, f};
    std::copy(all, all + 5, m.xclient.data.l);
    XSendEvent(d, root, False, SubstructureRedirectMask | SubstructureNotifyMask, &m);
  }
  bool at(Window w, Place &p, bool visible = false) {
    XWindowAttributes a;
    Window child;
    int x, y;
    if (!XGetWindowAttributes(d, w, &a) || (visible && a.map_state != IsViewable) ||
        !XTranslateCoordinates(d, w, root, 0, 0, &x, &y, &child)) return false;
    return p = {x, y, a.width, a.height}, true;
  }
  // Before the screen's size or the scale changes. `away`: they are a viewer's already.
  // Until windows have followed the last change, what they are now says nothing.
  void note(bool away, double ratio, bool following) {
    if (!following) drawn = ratio;
    each([&](Window w, long, long, bool full) {
      Place p;
      if (full || !at(w, p)) return;
      auto was = list(w, place, XA_CARDINAL);
      bool ours = (away || following) && was.size() == All;
      if (ours && following) return;
      // Terminals round to whole letters.
      auto near = [&](int i, long now, long by) { return std::abs(int(was[i]) - now) <= by; };
      if (!ours || !near(LastW, p.w, 40) || !near(LastH, p.h, 40)) {
        was.assign(All, 0);
        was[W] = p.w, was[H] = p.h;
        if (!away) was[HomeW] = p.w, was[HomeH] = p.h, was[Exact] = 1;
      } else if (near(LastX, p.x, 8) && near(LastY, p.y, 8)) return;
      else was[Exact] = 0;
      was[X] = p.x, was[Y] = p.y;
      mark(w, was, p);
    });
  }
  void mark(Window w, List &was, Place p) {
    was[LastX] = p.x, was[LastY] = p.y, was[LastW] = p.w, was[LastH] = p.h;
    XChangeProperty(d, w, place, XA_CARDINAL, 32, PropModeReplace, reinterpret_cast<unsigned char *>(was.data()), All);
  }
  // Once the window manager has acted: it may give a window another size than we asked for.
  void confirm() {
    each([&](Window w, long, long, bool full) {
      Place p;
      if (auto was = list(w, place, XA_CARDINAL); !full && was.size() == All && at(w, p)) mark(w, was, p);
    });
  }
  // Maximised ones once out of that and back: some window managers leave them at the
  // old size, and some programs still draw for it.
  void refill() {
    each([&](Window w, long wide, long high, bool full) {
      if (full) for (long add : {0, 1}) ask(w, "_NET_WM_STATE", add, wide, high, 2);
    });
  }
  // The others inside the screen, at their own size if there is room. `home`: the screen and
  // the scale are the desktop's own again.
  void fit(bool home, double ratio) {
    each([&](Window w, long, long, bool full) { if (!full) fit(w, home, ratio); });
    drawn = ratio;
  }
  // Every frame takes clicks where its window does. Xfce's window manager puts one without a
  // border around Chrome, and leaves its area for clicks at the size it had first: on a
  // screen that grew, clicks beside that went to what is behind.
  void clickable() {
    for (auto w : list(root, atom("_NET_CLIENT_LIST"), XA_WINDOW)) {
      Window top = w;
      for (Window up = w, r, *under; up && up != root; XFree(under)) {
        unsigned n;
        top = up;
        if (!XQueryTree(d, up, &r, &up, &under, &n)) break;
      }
      Place in, out;
      if (top == w || !at(w, in) || !at(top, out) || in.w != out.w || in.h != out.h) continue;
      if (clicks(w, in) == Whole && clicks(top, out) == Part) XShapeCombineMask(d, top, ShapeInput, 0, 0, None, ShapeSet);
    }
    XSync(d, False);
  }
  enum Clicks { Whole, Part, Shaped }; // the last is an area somebody chose
  Clicks clicks(Window w, Place p) {
    int n = 0, order = 0;
    auto *r = XShapeGetRectangles(d, w, ShapeInput, &n, &order); // null if the window has gone
    auto is = !r || n != 1 || r->x || r->y ? Shaped : r->width >= p.w && r->height >= p.h ? Whole : Part;
    if (r) XFree(r);
    return is;
  }
  template <class F> void each(F f) {
    auto wide = atom("_NET_WM_STATE_MAXIMIZED_HORZ"), high = atom("_NET_WM_STATE_MAXIMIZED_VERT"), whole = atom("_NET_WM_STATE_FULLSCREEN");
    for (auto w : list(root, atom("_NET_CLIENT_LIST"), XA_WINDOW)) {
      auto state = list(w, atom("_NET_WM_STATE"), XA_ATOM);
      auto is = [&](Atom a) { return std::count(state.begin(), state.end(), a) > 0; };
      auto type = list(w, atom("_NET_WM_WINDOW_TYPE"), XA_ATOM);
      if (!type.empty() && type[0] != atom("_NET_WM_WINDOW_TYPE_NORMAL") && type[0] != atom("_NET_WM_WINDOW_TYPE_DIALOG")) continue;
      // A game in full screen isn't touched.
      if (!is(whole)) f(w, wide, high, is(wide) && is(high));
    }
    XSync(d, False);
  }
  void fit(Window w, bool home, double ratio) {
    Place screen, now;
    auto was = list(w, place, XA_CARDINAL);
    if (was.size() != All || !at(root, screen) || !at(w, now)) return;
    // A program that follows the scale has changed its window by itself. Others keep theirs.
    double step = ratio / drawn, w1 = double(now.w) / was[LastW], h1 = double(now.h) / was[LastH];
    if (step > 1 ? std::max(w1, h1) > (1 + step) / 2 : std::min(w1, h1) < (1 + step) / 2) was[W] *= step, was[H] *= step;
    Place want{int(was[X]), int(was[Y]), long(was[W]), long(was[H])};
    if (home && was[HomeW]) want.w = was[HomeW], want.h = was[HomeH];
    auto frame = list(w, atom("_NET_FRAME_EXTENTS"), XA_CARDINAL); // left, right, top, bottom
    frame.resize(4);
    if (!home || !was[Exact]) {
      long left = frame[0], right = screen.w - frame[1], top = frame[2], bottom = screen.h - frame[3], given;
      XSizeHints hints{};
      if (!XGetWMNormalHints(d, w, &hints, &given) || !(hints.flags & PMinSize)) hints.min_width = hints.min_height = 1;
      want.w = std::max<long>(std::min(want.w, right - left), hints.min_width);
      want.h = std::max<long>(std::min(want.h, bottom - top), hints.min_height);
      // The top left corner counts most: menus and the title bar are there.
      want.x = std::max(left, std::min(want.x, right - want.w));
      want.y = std::max(top, std::min(want.y, bottom - want.h));
    }
    if (home) was = {ulong(want.x), ulong(want.y), ulong(want.w), ulong(want.h), ulong(want.w), ulong(want.h), 1, 0, 0, 0, 0};
    mark(w, was, want);
    if (want.x == now.x && want.y == now.y && want.w == now.w && want.h == now.h) return;
    // Static gravity: the place of the window itself, whatever its frame.
    auto move = [&](long x) { ask(w, "_NET_MOVERESIZE_WINDOW", StaticGravity | 0xf << 8 | 2 << 12, x, want.y, want.w, want.h); };
    // Openbox ignores a move by just the frame, which programs often ask for by mistake.
    if (now.x - want.x == long(frame[0]) && now.y - want.y == long(frame[2])) move(want.x + 1);
    move(want.x);
  }
};
