// Private Xvfb workload. Only a real button and key change the red marker to blue.
#include <X11/Xlib.h>
#include <X11/keysym.h>
#include <chrono>
#include <cstdio>
#include <thread>

int main() {
  auto d = XOpenDisplay(nullptr);
  if (!d) return 1;
  auto w = XCreateSimpleWindow(d, DefaultRootWindow(d), 0, 0, 1920, 1080, 0, 0, 0);
  XSelectInput(d, w, KeyPressMask | ButtonPressMask);
  XMapWindow(d, w);
  XSetInputFocus(d, w, RevertToParent, CurrentTime);
  auto gc = DefaultGC(d, 0);
  bool button = false, key = false;
  auto start = std::chrono::steady_clock::now();
  for (int t = 0; t < 3600; ++t) {
    while (XPending(d)) {
      XEvent event;
      XNextEvent(d, &event);
      if (event.type == ButtonPress) {
        auto b = event.xbutton;
        fprintf(stderr, "button %u at %d %d\n", b.button, b.x, b.y);
        button = b.button == 1 && b.x >= 478 && b.x <= 481 && b.y >= 538 && b.y <= 541;
      }
      if (event.type == KeyPress) {
        auto sym = XLookupKeysym(&event.xkey, 0);
        fprintf(stderr, "key %lu\n", sym);
        key = sym == XK_a;
      }
    }
    for (int y = 0; y < 1080; y += 60)
      for (int x = -96; x < 1920; x += 96) {
        unsigned i = (x+96)/96 + 23*(y/60);
        XSetForeground(d, gc, (i * 0x9e3779u) & 0xffffff);
        XFillRectangle(d, w, gc, x + (t*4)%96, y, 96, 60);
      }
    XSetForeground(d, gc, button && key ? 0x0000ff : 0xff0000);
    XFillRectangle(d, w, gc, 0, 0, 128, 128);
    XFlush(d);
    std::this_thread::sleep_until(start + std::chrono::nanoseconds((t+1)*1000000000LL/60));
  }
}
