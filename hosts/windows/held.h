// Whether a game holds the mouse: it hides the cursor and wants steps without an edge, not
// places. Windows doesn't say so. A hidden cursor alone proves nothing: a film and typing hide
// it too, but there it shows again as soon as the mouse moves.
#pragma once
#include <cstdint>
#include <cstdlib>
#include <utility>

struct Held {
  struct Look {
    bool showing = false, settled = false; // our last step has arrived
    long x = 0, y = 0;                     // where the cursor is
    long putX = 0, putY = 0;               // where our last step put it
    bool confined = false;                 // to less than all monitors (ClipCursor)
    bool covers = false;                   // the program in front fills the monitor
    const void *front = nullptr;           // its window
    uint64_t ms = 0;
    uint64_t wait = 250;                   // how long a film may take to show its cursor
  };
  enum State { Shown, Hidden, Holds };
  const char *why = "";
  bool back = false; // the game puts the cursor back itself, so it reads offsets

  void stepped(long dx, long dy) {
    fresh = true;
    if (hidden && steps < 2) since = seen;
    if (hidden) ++steps, travel += std::labs(dx) + std::labs(dy);
  }
  State look(const Look &l) {
    if (l.showing || l.front != who) {
      const bool step = fresh;
      *this = {};
      fresh = step, who = l.front;
    }
    const bool landed = l.settled && std::exchange(fresh, false);
    if (l.showing) return Shown;
    hidden = true, seen = l.ms;
    if (!holds && landed && (std::labs(l.x - l.putX) > 2 || std::labs(l.y - l.putY) > 2) && ++moved > 1)
      holds = back = true, why = "it puts the cursor back";
    if (!holds && l.confined) holds = true, why = "it keeps the cursor in its window";
    // A cursor that a game draws itself comes here too. It follows steps as well as places.
    // With one monitor this is a game's only sign: confined to all of it looks like not confined.
    // Two moves are enough, as at the picture's edge no more come. One may be the pointer coming in.
    if (!holds && l.covers && steps > 1 && travel > 60 && l.ms - since > l.wait)
      holds = true, why = "the cursor stays hidden while the mouse moves";
    return holds ? Holds : Hidden;
  }

private:
  bool hidden = false, holds = false, fresh = false;
  const void *who = nullptr;
  uint64_t seen = 0, since = 0; // the last look, and the one before the second step
  unsigned steps = 0, moved = 0;
  long travel = 0;
};
