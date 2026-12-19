// Where the Linux host puts the pointer while a program holds it and right after, on a
// private Xvfb. Built and run like linux_type.cpp.
#include "Live.h"
#include <algorithm>
#include <array>
#include <cstdio>
#include <string>
#include <thread>
#include <utility>
#include <vector>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/XKBlib.h>
#include "../../hosts/linux/input.h"

int main() {
  Display *d = XOpenDisplay(nullptr), *app = XOpenDisplay(nullptr);
  if (!d || !app) return 2;
  Input input{d};
  int w = input.w = DisplayWidth(d, 0), h = input.h = DisplayHeight(d, 0), bad = 0;
  auto send = [&](int kind, int x, int y) {
    Action a{};
    a.kind = kind, a.x = x, a.y = y;
    if (kind == 8) a.x = x * 65535 / (w - 1), a.y = y * 65535 / (h - 1);
    input.inject(a);
    XSync(d, False);
  };
  auto centre = [&] { XWarpPointer(app, None, DefaultRootWindow(app), 0, 0, 0, 0, w / 2, h / 2), XSync(app, False); };
  int px, py;
  auto look = [&] {
    Window r, c;
    int wx, wy;
    unsigned mask;
    XQueryPointer(app, DefaultRootWindow(app), &r, &c, &px, &py, &wx, &wy, &mask);
  };
  auto is = [&](const char *when, int x, int y) {
    look();
    bool ok = px == x && py == y;
    printf("%s: %d,%d, %s %d,%d\n", when, px, py, ok ? "as it should be," : "WRONG, not", x, y), bad += !ok;
  };
  send(8, 900, 400), is("a position", 900, 400);
  int off = 0;
  for (int x = 0; x < w; ++x) {
    send(8, x, x % h), look();
    off += px != x || py != x % h;
  }
  printf("%d of %d places are off\n", off, w), bad += off;
  send(8, 900, 400);
  // A game takes the pointer: steps, and it goes back to the middle after each.
  for (int i = 0; i < 5; ++i) centre(), send(1, 12, -3);
  is("captured steps", w / 2 + 12, h / 2 - 3);
  centre(), std::this_thread::sleep_for(std::chrono::seconds(1)); // however long ago it was
  send(8, 400, 400), is("the game has let go", 400, 400);
  send(8, 410, 405), is("and on", 410, 405);
  // A viewer that can't capture: positions go in as steps while a program puts the pointer back.
  centre(), send(8, 430, 405), is("held, from a viewer that sends positions", w / 2 + 20, h / 2);
  // The game still holds it, and one more position comes after steps.
  input.locked = true;
  centre(), send(1, 5, 5), centre();
  send(8, 440, 405), is("still held", w / 2 + 10, h / 2);
  return bad;
}
