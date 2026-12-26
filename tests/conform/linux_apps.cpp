// On a private 1280x1024 Xvfb with Openbox.
// g++ -std=c++20 -Icore/live/include tests/conform/linux_apps.cpp -lX11 -lXext -ldl
#include "Live.h"
#include <cassert>
#include <cstring>
#include <unistd.h>
#include <X11/Xlib.h>
#include "../../hosts/linux/apps.h"

int main() {
  auto d = XOpenDisplay(nullptr);
  assert(d);
  OneApp app(d);
  auto &desk = app.windows;
  auto w = XCreateSimpleWindow(d, app.root, 100, 80, 400, 300, 0, 0, 0);
  long pid = getpid();
  XChangeProperty(d, w, desk.atom("_NET_WM_PID"), XA_CARDINAL, 32, PropModeReplace, reinterpret_cast<unsigned char *>(&pid), 1);
  char machine[256]{};
  gethostname(machine, sizeof machine - 1);
  XTextProperty here{reinterpret_cast<unsigned char *>(machine), XA_STRING, 8, strlen(machine)};
  XSetWMClientMachine(d, w, &here);
  char title[] = "Example";
  XSetStandardProperties(d, w, title, title, None, nullptr, 0, nullptr);
  XClassHint hint{title, title};
  XSetClassHint(d, w, &hint);
  XMapWindow(d, w);
  char list[4096];
  auto path = Programs::program(pid);
  assert(app.settled([&] { return std::string(list, app.list(list, sizeof list)) == path + "\tExample\n"; }));
  assert(app.show(path, 0) && app.state(w) == (app.Wide | app.High));
  assert(app.back() && !app.state(w));
  assert(app.show(path, 0));
  app.maximize(w, false, app.High | app.Wide);
  assert(app.settled([&] { return !app.state(w); }));
  assert(!app.back());
  puts("list, fill, restore and leave a changed window alone: ok");
  Windows::Place p;
  assert(app.settled([&] { return desk.at(w, p) && p.w == 400 && p.h == 300; }));
  desk.note(false, 1, false);
  XResizeWindow(d, w, 1500, 1200);
  assert(app.settled([&] { return desk.at(w, p) && p.w > 1280; }));
  desk.fit(false, 1);
  assert(app.settled([&] { return desk.at(w, p) && p.w <= 1280 && p.h <= 1024; }));
  desk.confirm();
  desk.fit(true, 1);
  assert(app.settled([&] { return desk.at(w, p) && p.w == 400 && p.h == 300; }));
  puts("fit and restore an oversized window: ok");
}
