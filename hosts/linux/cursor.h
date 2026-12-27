// Cursor as its own sprite and position, so the movie never blurs it.
#include "note.h"
#include "mouse.h"
#include "windows.h"
#include <X11/extensions/Xfixes.h>
#include <algorithm>

struct Pointer {
  Windows &windows;
  Display *d = windows.d;
  Atom active = windows.atom("_NET_ACTIVE_WINDOW"), type = windows.atom("_NET_WM_WINDOW_TYPE");
  Atom desktop = windows.atom("_NET_WM_WINDOW_TYPE_DESKTOP");
  Window front = None;
  bool watching = false, full = false;
  unsigned long serial = 0;
  bool clear = false, sentLock = false;
  int logged = 0;
  ~Pointer() { stop(); }
  void stop() {
    if (watching) XSelectInput(d, windows.root, 0), watching = false;
    if (front) XSelectInput(d, front, 0), front = None;
  }
  Window focus() {
    Window w = None;
    int revert;
    XGetInputFocus(d, &w, &revert);
    return w;
  }
  // XFixes has just read the events too. Ask again only when something changed.
  void watch(const Mouse &mouse) {
    if (!clear) return stop();
    if (!watching) XSelectInput(d, windows.root, PropertyChangeMask), watching = true;
    bool changed = !front;
    for (XEvent e; XCheckMaskEvent(d, PropertyChangeMask | FocusChangeMask | StructureNotifyMask, &e);) {
      if (e.type == PropertyNotify) changed |= e.xproperty.atom == active;
      else if (e.xany.window == front) {
        if (e.type == DestroyNotify) front = None;
        changed = true;
      }
    }
    if (!changed) return;
    if (front) XSelectInput(d, front, 0), front = None;
    auto list = windows.list(windows.root, active, XA_WINDOW);
    // An explicit None means the desktop. Without a window manager use focus.
    if (list.empty() && !windows.list(windows.root, windows.atom("_NET_SUPPORTING_WM_CHECK"), XA_WINDOW).empty()) return;
    Window w = list.empty() ? focus() : list[0];
    if (!w || w == PointerRoot || w == windows.root) return;
    // A window may go away between requests. main's X error handler lets at() fail.
    XSelectInput(d, w, StructureNotifyMask | (list.empty() ? FocusChangeMask : 0));
    auto types = windows.list(w, type, XA_ATOM);
    Windows::Place p;
    // Focus could have left just before we started listening.
    if (std::count(types.begin(), types.end(), desktop) || !windows.at(w, p, true) || (list.empty() && focus() != w)) {
      XSelectInput(d, w, 0);
      return;
    }
    front = w, full = mouse.covers(p.x, p.y, p.w, p.h);
  }
  // Not while it is on another monitor than the shared one.
  static void tell(Live *live, int x, int y, unsigned w, unsigned h) {
    x -= place.x, y -= place.y;
    if (x < 0 || y < 0 || x >= int(w) || y >= int(h)) live_pointer(live, -1, -1);
    else live_pointer(live, float(x) / (w - 1), float(y) / (h - 1));
  }
  void echo(Live *live, unsigned w, unsigned h) {
    Window root, child;
    int x, y, wx, wy;
    unsigned mask;
    if (XQueryPointer(d, DefaultRootWindow(d), &root, &child, &x, &y, &wx, &wy, &mask))
      tell(live, x, y, w, h);
  }
  void report(Live *live, Mouse &mouse, bool position) {
    auto c = XFixesGetCursorImage(d);
    if (!c) return;
    unsigned w = mouse.w, h = mouse.h;
    if (position)
      tell(live, c->x, c->y, w, h);
    bool fresh = c->cursor_serial != serial && c->width && c->height && c->width <= SPRITE_SOURCE && c->height <= SPRITE_SOURCE;
    // XFixes gives premultiplied ARGB in longs; little-endian uint32 ARGB is BGRA bytes.
    std::vector<uint32_t> bgra;
    if (fresh) {
      bgra.assign(c->pixels, c->pixels + c->width * c->height);
      clear = std::all_of(bgra.begin(), bgra.end(), [](uint32_t p) { return !(p >> 24); });
    }
    // Never test with a grab of our own: that grab makes Firefox drop the lock.
    watch(mouse);
    bool lock = mouse.look(clear, front, full, live_clock() / 1'000'000);
    if (fresh || lock != sentLock) {
      Sprite s{c->width, c->height, c->xhot, c->yhot, w, h};
      // Hidden goes out as a clear 2x2 (viewer hides its cursor, stays absolute);
      // locked as one clear pixel (viewer captures and sends relative motion).
      if (clear) {
        s.width = s.height = lock ? 1 : 2, s.hot_x = s.hot_y = 0;
        bgra.assign(s.width * s.height, 0);
      }
      int state = lock ? 2 : clear;
      if (state != logged) note("cursor %s\n", lock ? "locked" : clear ? "hidden" : "shown"), logged = state;
      if (live_sprite(live, &s, reinterpret_cast<uint8_t *>(bgra.data())) >= 0)
        serial = c->cursor_serial, sentLock = lock;
    }
    XFree(c);
  }
};
