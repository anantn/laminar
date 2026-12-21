// The Linux host's typing, read back by a window that is slow to look, on a
// private Xvfb: every character arrives, including those its layout lacks.
// g++ -std=c++20 -O2 -Icore/live/include tests/conform/linux_type.cpp target/release/liblaminar_live.a
//   -lX11 -lXext -l:libXtst.so.6 -l:libcuda.so.1 -ldl -lm -pthread -o target/linux/type
// xvfb-run -a target/linux/type
// With a number, only reads for that many seconds and prints it (dictation.sh).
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

static std::u16string read(Display *app) {
  std::u16string got;
  XEvent e;
  while (XPending(app)) {
    XNextEvent(app, &e);
    if (e.type == MappingNotify) XRefreshKeyboardMapping(&e.xmapping);
    if (e.type != KeyPress) continue;
    KeySym s = NoSymbol;
    char none[8];
    XLookupString(&e.xkey, none, 8, &s, nullptr);
    if (s == XK_Return) got += u'\n';
    else if (!IsModifierKey(s)) got += char16_t(s & 0xffff);
  }
  return got;
}
int main(int n, char **v) {
  Display *typing = XOpenDisplay(nullptr), *app = XOpenDisplay(nullptr);
  if (!typing || !app) return 2;
  Window w = XCreateSimpleWindow(app, DefaultRootWindow(app), 0, 0, 100, 100, 0, 0, 0);
  XSelectInput(app, w, KeyPressMask | ExposureMask);
  XMapWindow(app, w);
  XEvent e;
  XWindowEvent(app, w, ExposureMask, &e);
  XSetInputFocus(app, w, RevertToParent, CurrentTime);
  XSync(app, False);
  if (n > 1) {
    for (int i = atoi(v[1]) * 20; i; --i) {
      for (char16_t c : read(app)) c < 128 ? putchar(c) : printf("<%04x>", unsigned(c));
      fflush(stdout);
      std::this_thread::sleep_for(std::chrono::milliseconds(50));
    }
    return 0;
  }
  const std::u16string text = u"Café “OK”, £5 – naïve Zoë’s “façade” Łódź… A1! ~é";
  {
    Input input{typing};
    for (char16_t c : text) {
      Action a{};
      a.kind = 4, a.key = c;
      if (!input.inject(a)) printf("not typed: %04x\n", unsigned(c));
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(300));
    auto got = read(app);
    if (got != text) {
      printf("typed %zu, read %zu:", text.size(), got.size());
      for (char16_t c : got) printf(" %04x", unsigned(c));
      puts("");
      return 1;
    }
  }
  {
    // A game looks once per picture at which keys are down.
    Input input{typing};
    auto down = [&](KeySym key) {
      char keys[32];
      auto code = XKeysymToKeycode(typing, key);
      return XQueryKeymap(typing, keys), keys[code / 8] >> code % 8 & 1;
    };
    double now = live_clock() * 1e-9;
    Action a{};
    a.kind = 4, a.key = ' ', a.modifiers = 8;
    input.inject(a);
    input.release(now + .03);
    bool held = down(XK_space) && down(XK_Shift_L);
    input.release(now + 1);
    bool up = !down(XK_space) && !down(XK_Shift_L);
    a.modifiers = 0;
    input.inject(a);
    a.key = 'b';
    input.inject(a);
    if (!held || !up || down(XK_space) || !down(XK_b)) return puts("a tap isn't held for a moment"), 1;
    // Left alone on a resting screen: one letter, not a row of them.
    read(app);
    a.key = 'c';
    input.inject(a);
    for (int i = 0; i < 1000; ++i) {
      input.release(live_clock() * 1e-9); // as the host's loop does
      std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    if (read(app) != u"c") return puts("a tap repeats"), 1;
  }
  puts("all characters arrived");
}
