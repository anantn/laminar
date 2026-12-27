// What goes to XTest, and when to ask the viewer for steps.
#pragma once
#include "place.h"
#include "../windows/held.h"
#include <algorithm>

struct Mouse {
  unsigned w = 1, h = 1; // Display's copy goes stale after RandR
  bool locked = false;
  struct Point {
    int x = -1, y = -1;
    bool operator==(const Point &) const = default;
  };
  struct Move { bool relative; int x, y; };

  bool covers(long x, long y, long width, long height) const {
    return x <= place.x && y <= place.y && x + width >= place.x + int(w) && y + height >= place.y + int(h);
  }
  // `window`: the program in front, 0 if X doesn't say.
  bool look(bool clear, unsigned long window, bool full, uint64_t ms) {
    // A hold can end before the viewer sends even one step. Neither the last
    // place nor a recent warp belongs to the next window or the game's menu.
    if ((hidden && !clear) || (front && front != window)) {
      locked = stepped = false, warpUntil = 0;
      placed = last = {};
    }
    hidden = clear, front = clear ? window : 0;
    Held::Look l;
    l.showing = !clear, l.front = reinterpret_cast<const void *>(front);
    l.covers = front && full, l.ms = ms;
    // Firefox shows the cursor over a full-screen video 500 ms after the first move.
    l.wait = 750;
    // X11 can't tell us about confinement. We see a warp before injecting
    // the next move, so leave Held's Windows check for a settled step off too.
    bool holds = game.look(l) == Held::Holds;
    return locked = clear && (locked || holds || ms < warpUntil);
  }

  Move motion(bool step, int x, int y, Point at, uint64_t ms) {
    // Only a move on our monitor counts. Another viewer window can put
    // the pointer on its own monitor (--beside).
    if (placed.x >= 0 && at != placed && at == inside(at)) warpUntil = ms + 500;
    bool relative = step;
    if (!step) {
      auto from = std::exchange(last, Point{x, y});
      if (stepped && !locked) warpUntil = 0;
      // Older viewers keep sending places. Take differences between them,
      // even when the game puts the pointer back between moves.
      if ((locked || ms < warpUntil) && from.x >= 0) relative = true, x -= from.x, y -= from.y;
    }
    stepped = step;
    if (relative) {
      Point end{at.x + x, at.y + y};
      placed = at.x < 0 ? Point{} : inside(end);
      // Keep the pointer on the shared monitor, but give a game every step
      // even when the pointer can't go any further.
      if (place.part && !locked && ms >= warpUntil && at.x >= 0 && placed != end)
        relative = false, x = placed.x, y = placed.y;
    } else placed = {x, y};
    int dx = relative ? x : x - at.x, dy = relative ? y : y - at.y;
    if ((relative || at.x >= 0) && (dx || dy)) game.stepped(dx, dy);
    return {relative, x, y};
  }

private:
  Held game;
  unsigned long front = 0;
  bool hidden = false;
  Point last, placed;
  bool stepped = false;
  uint64_t warpUntil = 0;
  Point inside(Point p) const {
    return {std::clamp(p.x, place.x, place.x + int(w) - 1), std::clamp(p.y, place.y, place.y + int(h) - 1)};
  }
};
