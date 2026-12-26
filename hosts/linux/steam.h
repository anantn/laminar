// Steam's own window at the scale of the desktop. Steam looks at that only when it starts
// and when Big Picture closes. So Big Picture opens and closes once, for about a second,
// when its window is there and none of its games runs. Included by main.cpp.
#pragma once
#include "../../core/live/include/Live.h"
#include "windows.h"
#include "place.h"
#include <chrono>
#include <condition_variable>
#include <dirent.h>
#include <cmath>
#include <cstring>
#include <fstream>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <time.h>
#include <unistd.h>

class SteamWindow {
  using Clock = std::chrono::steady_clock;
  std::string name;
  std::mutex mutex;
  std::condition_variable_any wake;
  Place part;
  double want = 1;    // the scale against the desktop's own, and since when
  double since = 0;
  Clock::time_point after{}; // a viewer's Big Picture ("Start in") comes first
  std::jthread worker;

  static double uptime() {
    timespec t;
    clock_gettime(CLOCK_BOOTTIME, &t);
    return t.tv_sec + t.tv_nsec * 1e-9;
  }
  // When Steam started, 0 if it doesn't run.
  static double started() {
    double found = 0;
    DIR *proc = opendir("/proc");
    while (auto p = proc ? readdir(proc) : nullptr) {
      std::string all, at = std::string("/proc/") + p->d_name;
      if (!isdigit(p->d_name[0]) || !std::getline(std::ifstream(at + "/comm"), all) || all != "steam") continue;
      if (!std::getline(std::ifstream(at + "/stat"), all)) continue;
      size_t field = all.rfind(')');
      for (int i = 0; i < 20 && field != all.npos; ++i) field = all.find(' ', field + 1);
      if (field != all.npos) found = std::max(found, atof(&all[field]) / sysconf(_SC_CLK_TCK));
    }
    if (proc) closedir(proc);
    return found;
  }

  struct Eyes {
    Display *d;
    Windows windows{d};
    // Outlives a crash of the host: the scale Steam draws at, in thousandths, and its window's place before.
    Atom mark = windows.atom("_LAMINAR_STEAM");
    explicit Eyes(Display *own) : d(own) {}
    // Its window, and whether one of its windows covers the screen.
    std::pair<Window, bool> look() {
      Window found = 0;
      bool big = false;
      for (auto w : windows.list(windows.root, windows.atom("_NET_CLIENT_LIST"), XA_WINDOW)) {
        XClassHint kind{};
        if (!XGetClassHint(d, w, &kind)) continue;
        bool steam = (kind.res_name && !strcmp(kind.res_name, "steamwebhelper")) || (kind.res_class && !strcmp(kind.res_class, "steam"));
        XFree(kind.res_name), XFree(kind.res_class);
        if (!steam) continue;
        auto state = windows.list(w, windows.atom("_NET_WM_STATE"), XA_ATOM);
        auto is = [&](const char *a) { return std::count(state.begin(), state.end(), windows.atom(a)) > 0; };
        big |= is("_NET_WM_STATE_FULLSCREEN");
        XTextProperty title{}; // Steam's is UTF-8, which XFetchName leaves out
        if (XGetWMName(d, w, &title) && title.value && !strcmp(reinterpret_cast<char *>(title.value), "Steam") && !is("_NET_WM_STATE_HIDDEN")) found = w;
        if (title.value) XFree(title.value);
      }
      return {found, big};
    }
    std::vector<unsigned long> kept() { return windows.list(windows.root, mark, XA_CARDINAL); }
    template <class F> bool until(std::stop_token stop, F done) {
      for (int i = 0; i < 100 && !stop.stop_requested(); ++i, std::this_thread::sleep_for(std::chrono::milliseconds(50)))
        if (done()) return true;
      return false;
    }
    // False: not now.
    bool draw(double scale, double since, Place part, std::stop_token stop) {
      auto [window, big] = look();
      auto note = kept();
      double at = note.size() == 5 ? note[0] / 1000. : 1;
      if (at == scale) return true;
      // Started since, or it looks when its Big Picture closes. It is as it should be then.
      bool told = big || started() > since;
      if (!told && !window) return false;
      Windows::Place p{}, screen{};
      if (window) windows.at(window, p);
      windows.at(windows.root, screen);
      screen.w -= part.x, screen.h -= part.below;
      if (note.size() != 5) note = {1000, ulong(p.x), ulong(p.y), ulong(p.w), ulong(p.h)};
      if (!told) {
        auto front = windows.list(windows.root, windows.atom("_NET_ACTIVE_WINDOW"), XA_WINDOW);
        // Nor over a film.
        auto state = front.empty() ? front : windows.list(front[0], windows.atom("_NET_WM_STATE"), XA_ATOM);
        if (std::count(state.begin(), state.end(), windows.atom("_NET_WM_STATE_FULLSCREEN"))) return false;
        struct Wait { Eyes *eyes; std::stop_token stop; Window before, now; } wait{this, stop, window, 0};
        auto seen = [](void *p, int32_t there) {
          auto &w = *static_cast<Wait *>(p);
          return w.eyes->until(w.stop, [&] {
            auto [now, covered] = w.eyes->look();
            w.now = now;
            return there ? covered : !covered && now && now != w.before;
          });
        };
        if (!live_redraw_steam(seen, &wait)) return false;
        window = wait.now;
        if (window && p.w) {
          if (scale == 1 && note[3]) p = {long(note[1]), long(note[2]), long(note[3]), long(note[4])};
          else p.w = std::min<long>(p.w * scale / at, screen.w), p.h = std::min<long>(p.h * scale / at, screen.h);
          windows.ask(window, "_NET_MOVERESIZE_WINDOW", StaticGravity | 0xf << 8 | 2 << 12, p.x, p.y, p.w, p.h);
        }
        // Unless someone has turned to another one meanwhile.
        auto now = windows.list(windows.root, windows.atom("_NET_ACTIVE_WINDOW"), XA_WINDOW);
        if (!front.empty() && front[0] && front[0] != window && (now.empty() || !now[0] || now[0] == window)) windows.ask(front[0], "_NET_ACTIVE_WINDOW", 2, 0, 0);
      }
      note[0] = lround(scale * 1000);
      if (scale == 1) XDeleteProperty(d, windows.root, mark);
      else XChangeProperty(d, windows.root, mark, XA_CARDINAL, 32, PropModeReplace, reinterpret_cast<unsigned char *>(note.data()), 5);
      XSync(d, False);
      return true;
    }
  };

  void run(std::stop_token stop) {
    std::unique_ptr<Display, decltype(&XCloseDisplay)> own(XOpenDisplay(name.c_str()), XCloseDisplay);
    if (!own) return;
    Eyes eyes(own.get());
    std::unique_lock lock(mutex);
    for (double done = 0; !stop.stop_requested();) {
      if (!wake.wait(lock, stop, [&] { return want != done; })) return;
      if (wake.wait_until(lock, stop, after, [&] { return Clock::now() >= after; }); stop.stop_requested()) return;
      if (Clock::now() < after) continue;
      auto [scale, from] = std::pair(want, since);
      auto screen = part;
      lock.unlock();
      bool ok = eyes.draw(scale, from, screen, stop);
      lock.lock();
      if (ok) done = scale;
      else after = std::max(after, Clock::now() + std::chrono::seconds(5));
    }
  }

public:
  explicit SteamWindow(Display *d) : name(DisplayString(d)) {}
  void scale(double now, Place screen = {}) {
    std::lock_guard lock(mutex);
    part = screen;
    if (now == want && worker.joinable()) return;
    want = now, since = uptime(), after = Clock::now() + std::chrono::seconds(2);
    if (!worker.joinable()) worker = std::jthread([this](std::stop_token stop) { run(stop); });
    wake.notify_all();
  }
};
