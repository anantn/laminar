// The Linux host's mouse buttons, read back by a window on a private Xvfb: several
// down at once, up in any order, and nothing down after a silent viewer, a lost
// session or a host that died.
// Build as linux_type.cpp, then: xvfb-run -a target/linux/buttons
#include "Live.h"
#include <algorithm>
#include <array>
#include <cstdio>
#include <string>
#include <thread>
#include <vector>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/XKBlib.h>
#include "../../hosts/linux/input.h"

int main() {
  Display *host = XOpenDisplay(nullptr), *app = XOpenDisplay(nullptr);
  if (!host || !app) return 2;
  Window w = XCreateSimpleWindow(app, DefaultRootWindow(app), 0, 0, 400, 400, 0, 0, 0);
  XSelectInput(app, w, ButtonPressMask | ButtonReleaseMask | ExposureMask);
  XMapWindow(app, w);
  XEvent e;
  XWindowEvent(app, w, ExposureMask, &e);
  int failed = 0;
  auto expect = [&](const char *what, std::string want) {
    std::string got;
    XSync(host, False);
    XSync(app, False);
    while (XPending(app)) {
      XNextEvent(app, &e);
      if (e.type == ButtonPress || e.type == ButtonRelease)
        got += (e.type == ButtonPress ? "+" : "-") + std::to_string(e.xbutton.button);
    }
    printf("%s: %s\n", what, got == want ? "ok" : (got + ", not " + want).c_str());
    failed += got != want;
  };
  auto send = [](Input &input, int kind, int key = 0) {
    Action a{};
    a.kind = kind, a.key = key;
    if (kind == 8) a.x = a.y = 6000;
    return input.inject(a);
  };
  {
    Input input{host};
    send(input, 8);
    send(input, 6, 1);
    for (int i = 0; i < 2; ++i) send(input, 6), send(input, 6), send(input, 7);
    for (int key : {3, 4, 2, 0}) send(input, 6, key);
    for (int key : {1, 4, 0, 3, 2}) send(input, 7, key);
    expect("aim, fire twice, then all five", "+3+1-1+1-1+8+9+2+1-3-9-1-8-2");
    send(input, 6, 1), send(input, 6, 0);
    double now = live_clock() * 1e-9;
    input.release(now + 1.9);
    expect("a viewer silent for 1.9 s", "+3+1");
    input.release(now + 2.1);
    expect("and for 2.1 s", "-1-3");
    for (int key : {0, 1, 3, 4}) send(input, 6, key);
    expect("four down", "+1+3+8+9");
  }
  expect("the session ends", "-1-3-8-9");
  // A host that died left these down. The next one starts clean.
  for (unsigned b : {1, 3, 8, 9}) XTestFakeButtonEvent(host, b, True, 0);
  expect("a host dies", "+1+3+8+9");
  Input next{host};
  next.clear();
  expect("the next one starts", "-1-3-8-9");
  return failed != 0;
}
