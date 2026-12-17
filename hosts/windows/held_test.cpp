// When a game holds the mouse, by what Windows says while people play, watch and type.
//   c++ -std=c++20 hosts/windows/held_test.cpp -o /tmp/held && /tmp/held
#include "held.h"
#include <cstdio>

struct Try {
  Held held;
  Held::Look l;
  int front = 0;
  Held::State now = Held::Shown;
  Try() { l.showing = true, l.front = &front, l.ms = 1000, l.x = l.putX = 900, l.y = l.putY = 500, look(); }
  Held::State look() { return l.ms += 33, now = held.look(l); }
  // The mouse moves for so long. `follow`: the cursor goes along.
  void move(int looks, bool follow = true) {
    for (int i = 0; i < looks; ++i) {
      for (int k = 0; k < 4; ++k) held.stepped(6, 0), l.putX += 6;
      if (follow) l.x = l.putX;
      else l.putX = l.x + 24;
      look();
    }
  }
};
static int failed = 0;
static void is(const char *what, bool ok) { printf("%s  %s\n", ok ? "ok  " : "FAIL", what), failed += !ok; }

int main() {
  { Try t; t.move(60); is("the desktop: never", t.now == Held::Shown); }
  {
    Try t; // full screen, and no steps yet
    t.l.showing = false, t.l.covers = true;
    for (int i = 0; i < 9000; ++i) t.look();
    is("a film: only hidden", t.now == Held::Hidden);
    t.move(4);
    is("the mouse is nudged: not held in the moment before the player shows the cursor", t.now == Held::Hidden);
    t.l.showing = true, t.look();
    is("then shown", t.now == Held::Shown);
  }
  {
    Try t; // typing hides it, in a window of any size, until the mouse moves
    t.l.showing = false, t.l.settled = true;
    for (int i = 0; i < 100; ++i) t.look();
    is("typing: only hidden", t.now == Held::Hidden);
  }
  {
    Try t; // turning in a game that reads the mouse itself: the cursor runs to the edge
    t.l.showing = false, t.l.covers = true;
    t.move(20);
    is("a full screen game that hides it while the mouse moves: held", t.now == Held::Holds && !t.held.back);
    for (int i = 0; i < 300; ++i) t.look();
    is("still, with the mouse at rest", t.now == Held::Holds);
    t.l.showing = true;
    is("its menu shows a cursor: let go at once", t.look() == Held::Shown);
  }
  {
    Try t; // the pointer comes into the picture over a full screen program that draws nothing new
    t.l.showing = false, t.l.covers = true;
    t.look(), t.held.stepped(700, 0);
    for (int i = 0; i < 30; ++i) t.look();
    is("one jump alone: only hidden", t.now == Held::Hidden);
    t.held.stepped(500, 0), t.look();
    is("a second one, late: the program gets its moment again", t.now == Held::Hidden);
    for (int i = 0; i < 8; ++i) t.look();
    is("it stays hidden: held, though nothing comes after it", t.now == Held::Holds);
  }
  {
    Try t; // a game in a window that keeps the cursor inside
    t.l.showing = false, t.l.confined = true;
    is("confined and hidden: held at once", t.look() == Held::Holds);
    int other = 0;
    t.l.front = &other, t.l.confined = false;
    is("another program comes to the front: let go", t.look() == Held::Hidden);
  }
  { Try t; t.l.confined = true, t.move(30); is("confined with a cursor (a strategy game): never", t.now == Held::Shown); }
  {
    Try t; // a game in a window that puts the cursor back after each step
    t.l.showing = false, t.l.settled = true;
    t.move(3, false);
    is("put back: held, by offsets", t.now == Held::Holds && t.held.back);
  }
  printf("%s\n", failed ? "failed" : "all passed");
  return failed != 0;
}
