// X11's mouse without a display. The point before each move is what X reports.
//   c++ -std=c++20 hosts/linux/mouse_test.cpp -o target/mouse && target/mouse
#include "mouse.h"
#include <cstdio>

static int failed = 0;
static void is(const char *what, bool ok) { printf("%s  %s\n", ok ? "ok  " : "FAIL", what), failed += !ok; }

struct Try : Mouse {
  uint64_t ms = 1000;
  Try() { w = 2560, h = 1440; }
  bool see(int after = 33, unsigned long window = 2, bool full = true) {
    return look(true, window, full, ms += after);
  }
  Move to(int x, int from, int y = 720) { return motion(false, x, y, {from, 720}, ms); }
  void back() {
    see(33, 2, false);
    to(800, 790);
    auto m = to(810, 1280); // the game put it back in the middle
    is("a windowed game: steps as soon as it puts the pointer back", m.relative && m.x == 10);
    is("held without waiting for full screen", see(33, 2, false));
  }
};

int main() {
  {
    Try t;
    is("Skyrim starts with a clear cursor", !t.see());
    t.to(2510, 2460), t.to(2559, 2510);
    is("give a player time to show its cursor", !t.see(250) && !t.see(500));
    is("held with no warp and no more places at the edge", t.see());
    is("still held at rest", t.see(3000));
    auto m = t.motion(true, 47, -2, {2559, 720}, t.ms);
    is("the whole step goes past the edge", m.relative && m.x == 47 && m.y == -2);
    is("another full screen window: let go at once", !t.see(1, 3) && !t.see(800, 3));
  }
  {
    Try t;
    t.see();
    is("a full screen film, still", !t.see(60000));
    t.to(900, 600), t.to(1000, 900);
    is("the player shows its cursor on motion", !t.see(100) && !t.look(false, 2, true, t.ms += 33));
    is("it hides again with no more motion", !t.see() && !t.see(3000));
  }
  {
    Try t;
    t.see();
    bool held = false;
    for (int i = 0; i < 16; i++) t.to(900 + 20 * i, 880 + 20 * i), held |= t.see();
    is("a video in Firefox: the cursor shows after half a second of motion", !held && !t.look(false, 2, true, t.ms += 33));
  }
  {
    Try t;
    t.see();
    t.to(1300, 700), t.to(1300, 1300);
    is("typing full screen: one move, even reported twice", !t.see(700));
    t.motion(true, 100, 0, {1300, 720}, t.ms);
    is("the editor shows it on the next move", !t.see() && !t.look(false, 2, true, t.ms += 33));
  }
  {
    Try t;
    t.see(33, 0);
    t.to(100, 0), t.to(200, 100), t.to(210, 200);
    is("no window: moves alone never", !t.see(800, 0) && !t.see(800, 0));
    t.to(300, 1280);
    is("a screen without a window manager: putting it back still counts", t.see(33, 0) && t.see(3000, 0));
    is("shows again: let go", !t.look(false, 0, false, t.ms += 33) && !t.see(1, 0));
  }
  {
    Try t;
    t.see();
    t.to(400, 210), t.to(500, 400);
    is("the game went behind a smaller window", !t.see(33, 3, false));
    t.to(600, 500), t.to(700, 600);
    is("the front window alone counts", !t.see(800, 3, false));
  }
  for (bool steps : {false, true}) {
    Try t;
    t.back();
    if (steps) t.motion(true, 20, 0, {1280, 720}, t.ms);
    is("shows again: let go", !t.look(false, 2, false, t.ms += 33));
    auto m = t.to(120, 1280, 330);
    is(steps ? "first place after steps" : "first place after a hold without steps", !m.relative && m.x == 120 && m.y == 330);
    is("the old warp can't start a new hold", !t.see(1, 2, false));
    m = t.motion(false, 125, 321, {1280, 720}, t.ms);
    is("a fresh warp works at once from the new place", m.relative && m.x == 5 && m.y == -9 && t.see(1, 2, false));
  }
  {
    Try t;
    t.back();
    auto m = t.to(830, 1280);
    is("an older viewer keeps sending places", m.relative && m.x == 20);
    t.motion(true, 3, 0, {1280, 720}, t.ms);
    t.see(700, 2, false);
    m = t.to(840, 1283);
    is("a place after a step while still held", m.relative && m.x == 10);
    t.to(850, 1280);
    is("switch windows during a warp", !t.see(1, 3, false) && !t.to(100, 1280).relative);
  }
  {
    Try t;
    t.to(800, 700);
    t.motion(true, 12, 0, {1280, 720}, t.ms);
    is("back to places before the next cursor report", !t.to(150, 1280).relative && !t.to(160, 150).relative);
  }
  {
    place = {1000, 100, 0, true};
    Try t;
    is("only the shared monitor", t.covers(1000, 100, 2560, 1440) && !t.covers(0, 0, 2560, 1440));
    t.see();
    auto m = t.motion(true, 50, 0, {3540, 720}, t.ms);
    is("stop at the monitor's edge before the hold", !m.relative && m.x == 3559);
    t.motion(true, -80, 0, {3559, 720}, t.ms);
    is("captured steps count too", t.see(800));
    m = t.motion(true, 120, 0, {3479, 720}, t.ms);
    is("a game gets the step across that edge", m.relative && m.x == 120);
  }
  return failed != 0;
}
