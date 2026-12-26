// One of several monitors on the Linux host: xrandr's answers read, and the keyboard
// and pointer of a viewer that sees only a part of a private Xvfb. The picture itself:
// linux_capture.cpp "exact COUNT X Y WIDTH HEIGHT".
// Build as linux_type.cpp, then: xvfb-run -a -s "-screen 0 3000x1200x24" target/linux/monitors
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
#include "../../hosts/linux/display.h"

static int failed = 0;
static void expect(const char *what, const std::string &got, const std::string &want) {
  printf("%s: %s\n", what, got == want ? "ok" : (got + ", not " + want).c_str());
  failed += got != want;
}
// A window over every monitor that shows a red square where it is clicked, for
// nat::conform::input_viewer, and says where on the whole screen that was.
static int paint() {
  Display *d = XOpenDisplay(nullptr);
  if (!d) return 2;
  XSetWindowAttributes a{};
  a.override_redirect = True, a.event_mask = ButtonPressMask;
  auto w = XCreateWindow(d, DefaultRootWindow(d), 0, 0, DisplayWidth(d, 0), DisplayHeight(d, 0), 0, CopyFromParent, InputOutput, nullptr, CWOverrideRedirect | CWEventMask, &a);
  auto gc = XCreateGC(d, w, 0, nullptr);
  auto square = [&](unsigned long color, int x, int y) { XSetForeground(d, gc, color), XFillRectangle(d, w, gc, x - 12, y - 12, 25, 25); };
  XSetWindowBackground(d, w, 0);
  XSelectInput(d, DefaultRootWindow(d), StructureNotifyMask);
  XMapRaised(d, w);
  for (int x = -99, y = -99;;) {
    XEvent e;
    XNextEvent(d, &e);
    if (e.type == ConfigureNotify) { // the viewer's display came or went
      XResizeWindow(d, w, e.xconfigure.width, e.xconfigure.height);
      XClearWindow(d, w);
    }
    if (e.type != ButtonPress) continue;
    square(0, x, y), square(0xff0000, x = e.xbutton.x, y = e.xbutton.y);
    XFlush(d);
    printf("click %d %d\n", x, y), fflush(stdout);
  }
}

int main(int argc, char **) {
  if (argc > 1) return paint();
  // A real EDID's first 128 bytes, with a name of its own in the fourth block.
  std::string edid = std::string(108, '0') + std::string(36, '1') + std::string(36, '2') + "000000fc0044454c4c205532373230510a20" + std::string(40, '0');
  std::string props = "Screen 0: minimum 8 x 8, current 4480 x 1440, maximum 32767 x 32767\n"
                      "DP-0 connected primary 2560x1440+1920+0 (normal left) 597mm x 336mm\n\tEDID: \n";
  for (size_t i = 0; i < edid.size(); i += 32) props += "\t\t" + edid.substr(i, 32) + "\n";
  props += "\tBorderDimension: 4 \n   2560x1440     59.95*+\nHDMI-0 connected 1920x1080+0+0 (normal left)\n\tsupported: 1\nDP-1 disconnected (normal left)\n";
  auto all = Monitors::read("Monitors: 3\n 0: +HDMI-0 1920/509x1080/286+0+0  HDMI-0\n 1: +*DP-0 2560/597x1440/336+1920+0  DP-0\n 2: +DP-3 1920/509x1080/286+0+0  DP-3\n", props);
  expect("the primary one first, a mirror once", Monitors::text(all), "DP-0\tDELL U2720Q\t1920\t0\t2560\t1440\nHDMI-0\tHDMI-0\t0\t0\t1920\t1080\n");
  expect("one left of the main one", Monitors::text(Monitors::read(" 0: +*A 100/1x200/1+0+0  A\n 1: B 100/1x200/1-100+20  B\n", "")), "A\tA\t0\t0\t100\t200\nB\tB\t-100\t20\t100\t200\n");
  expect("none", Monitors::text(Monitors::read("Monitors: 0\n", "")), "");
  auto mode = [](const char *text) { auto m = Monitors::mode(text); return m.output + " " + m.mode + " " + m.rate + " " + std::to_string(m.shown); };
  expect("two that show something", mode("Screen 0: current 3200 x 1080\nDP-0 disconnected (normal)\nDP-2 connected 1280x1024+0+0\n   1920x1080     60.00 +\n   1280x1024     85.02    75.02*   60.02  \nDP-4 connected primary 1920x1080+1280+0\n   1920x1080     59.95*+\n"), "DP-2 1280x1024 75.02 2");
  expect("a mode listed twice", mode("DP-0 connected\n   1920x1080     143.98*+  60.00\n   1920x1080     143.98*\n"), "DP-0 1920x1080 143.98 1");
  expect("a mode with a blank in its name", mode("DP-0 connected\n   my mode     143.98*+  60.00\n"), "DP-0   1");
  expect("a mode with a quote in its name", mode("DP-0 connected\n   it's     143.98*+  60.00\n"), "DP-0   1");
  expect("a screen without an output", mode("Screen 0: minimum 8 x 8, current 640 x 480\n"), "   0");

  std::string screen = "Screen 0: minimum 8 x 8, current 3640 x 1920, maximum 32767 x 32767\n";
  std::string first = "DP-0 connected primary 2560x1440+0+200 (0x72) normal (normal left) 0mm x 0mm";
  std::string info = "\n\tTransform: 1 0 0\n\t 0 1 0\n\t 0 0 1\n  a mode's name (0x72) 135MHz *current\n";
  auto choices = [&](std::string text) { return std::to_string(Outputs::read(screen + text).choices(false, {})); };
  expect("a made-up monitor", choices(first + info), "3");
  expect("a monitor with only an EDID", choices(first + info + "\tEDID: \n"), "7");
  expect("a monitor that pans", choices(first + " panning 2560x1440+0+200" + info), "2");
  expect("missing mode", choices(first + "\n"), "2");
  expect("a transform", choices(first + "\n\tTransform: 1.5 0 0\n 0 1 0\n 0 0 1\n  a *current\n"), "2");
  auto second = info;
  second.replace(second.find("0x72"), 4, "0x67");
  auto two = Outputs::read(screen + first + info + "DP-2 connected 1080x1920+2560+0 (0x67) left (normal left) 509mm x 286mm" + second);
  expect("two exact modes and their places", two.set, " --output DP-0 --mode 0x72 --pos 0x200 --rotate normal --primary"
                                                    " --output DP-2 --mode 0x67 --pos 2560x0 --rotate left");
  expect("both choices", std::to_string(two.choices(false, {})), "7");
  expect("no Extended with NVIDIA and a monitor", std::to_string(two.choices(true, "Openbox")), "6");

  auto one = Outputs::read(screen + first + info + "\tEDID: \n");
  auto offered = [](Outputs outputs, const char *wm, int shown) {
    int n = outputs.choices(false, wm);
    if (n == 2) n = outputs.existing(shown);
    return std::to_string(n) + (outputs.real ? " monitor" : " resize");
  };
  for (auto wm : {"GNOME Shell", "Mutter (Muffin)", "KWin", "Unknown"}) {
    expect(wm, offered(one, wm, 1), "3 resize");
    expect(wm, offered(two, wm, 2), "2 monitor");
  }
  expect("unreadable layout, no output", offered({}, "Openbox", 0), "3 resize");
  expect("unreadable layout, one output", offered({}, "Openbox", 1), "3 resize");
  expect("unreadable layout, two outputs", std::to_string(Outputs{}.existing(2)), "2");
  for (auto wm : {"Xfwm4", "Metacity (Marco)"}) expect(wm, std::to_string(two.choices(false, wm)), "6");
  expect("Openbox", std::to_string(two.choices(false, "Openbox")), "7");
  expect("i3, one monitor", offered(one, "i3", 1), "6 monitor");
  expect("i3, two monitors", offered(two, "i3", 2), "2 monitor");

  Display *d = XOpenDisplay(nullptr);
  if (!d) return 2;
  auto at = [&] {
    XSync(d, False);
    Window root, child;
    int x, y, wx, wy;
    unsigned mask;
    XQueryPointer(d, DefaultRootWindow(d), &root, &child, &x, &y, &wx, &wy, &mask);
    return std::to_string(x) + "," + std::to_string(y);
  };
  for (bool part : {true, false}) {
    place = part ? Place{1000, 100, 380, true} : Place{};
    Input input{d};
    input.w = part ? 1280 : 3000, input.h = part ? 720 : 1200;
    auto send = [&](int kind, int x, int y) {
      Action a{};
      a.kind = kind, a.x = x, a.y = y;
      input.inject(a);
      return at();
    };
    printf("%s\n", part ? "a monitor at 1000,100" : "the whole screen");
    expect("top left", send(8, 0, 0), part ? "1000,100" : "0,0");
    expect("bottom right", send(8, 65535, 65535), part ? "2279,819" : "2999,1199");
    send(8, 32767, 32767);
    expect("a step", send(1, 10, -7), part ? "1649,452" : "1509,592");
    send(8, 65535, 32767);
    // The next monitor is right there, and the viewer doesn't see it.
    expect("steps past the edge", send(1, 50, 3), part ? "2279,462" : "2999,602");
    expect("and back", send(1, -20, 0), part ? "2259,462" : "2979,602");
    // A game that holds the pointer gets every step, whatever is there.
    input.locked = true;
    send(1, 100, 0);
    if (part) expect("held by a game", at(), "2359,462");
    input.locked = false;
    // Another window of the viewer had the pointer on its own monitor. That is no game's doing.
    if (part) std::this_thread::sleep_for(std::chrono::milliseconds(600)), XWarpPointer(d, None, DefaultRootWindow(d), 0, 0, 0, 0, 50, 60);
    if (part) {
      expect("back from another monitor", send(1, 5, 6), "1005,106");
      XWarpPointer(d, None, DefaultRootWindow(d), 0, 0, 0, 0, 50, 60);
      expect("back with an absolute position", send(8, 32767, 32767), "1639,459");
    }
  }
  XCloseDisplay(d);
  return failed != 0;
}
