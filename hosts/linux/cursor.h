// Cursor as its own sprite and position, so the movie never blurs it.
#include "note.h"
#include "place.h"
#include <X11/extensions/Xfixes.h>
#include <algorithm>
#include <chrono>

struct Pointer {
  unsigned long serial = 0;
  bool clear = false, locked = false, warped = false;
  int logged = 0;
  // Not while it is on another monitor than the shared one.
  static void tell(Live *live, int x, int y, unsigned w, unsigned h) {
    x -= place.x, y -= place.y;
    if (x < 0 || y < 0 || x >= int(w) || y >= int(h)) live_pointer(live, -1, -1);
    else live_pointer(live, float(x) / (w - 1), float(y) / (h - 1));
  }
  void echo(Display *d, Live *live, unsigned w, unsigned h) {
    Window root, child;
    int x, y, wx, wy;
    unsigned mask;
    if (XQueryPointer(d, DefaultRootWindow(d), &root, &child, &x, &y, &wx, &wy, &mask))
      tell(live, x, y, w, h);
  }
  void report(Display *d, Live *live, unsigned w, unsigned h, bool position) {
    auto c = XFixesGetCursorImage(d);
    if (!c) return;
    if (position)
      tell(live, c->x, c->y, w, h);
    bool fresh = c->cursor_serial != serial && c->width && c->height && c->width <= SPRITE_SOURCE && c->height <= SPRITE_SOURCE;
    // XFixes gives premultiplied ARGB in longs; little-endian uint32 ARGB is BGRA bytes.
    std::vector<uint32_t> bgra;
    if (fresh) {
      bgra.assign(c->pixels, c->pixels + c->width * c->height);
      clear = std::all_of(bgra.begin(), bgra.end(), [](uint32_t p) { return !(p >> 24); });
    }
    // Pointer lock is a hidden cursor that the app keeps re-centring. Never test
    // for it with a grab of our own: that grab makes Firefox drop the lock.
    bool lock = clear && (warped || locked); // held until the cursor shows again
    if (fresh || lock != locked) {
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
        serial = c->cursor_serial, locked = lock;
    }
    XFree(c);
  }
};
