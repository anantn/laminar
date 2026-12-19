// Whether the desktop here is locked. Neither X11 nor Wayland has a word for it. Desktops tell
// logind, and other lock screens are programs of their own. Asked all through a
// session, so another thread looks, once a second and only while someone asks.
// Words are typed only on an answer that is at most a quarter of a second old.
#pragma once
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <dirent.h>
#include <fstream>
#include <mutex>
#include <string>
#include <thread>

struct Locked {
  // A name in /proc is cut at 15 letters. Not those that also run while the
  // desktop is open, as xscreensaver and xfce4-screensaver do.
  static bool screen(const std::string &name) {
    for (auto s : {"kscreenlocker_g", "i3lock", "xsecurelock", "slock", "xlock", "swaylock", "xtrlock",
                   "xscreensaver-au", "physlock", "vlock", "hyprlock", "gtklock", "waylock"})
      if (name == s) return true;
    return false;
  }
  static bool program() {
    DIR *proc = opendir("/proc");
    if (!proc) return false;
    bool found = false;
    while (auto p = found ? nullptr : readdir(proc)) {
      if (!isdigit(p->d_name[0])) continue;
      std::string name;
      std::getline(std::ifstream(std::string("/proc/") + p->d_name + "/comm"), name);
      found = screen(name);
    }
    closedir(proc);
    return found;
  }
  // logind's word: 1 locked, 0 not, -1 if there is no logind to ask.
  static int hint() {
    FILE *f = popen("loginctl show-session auto -p LockedHint --value 2>/dev/null", "re");
    if (!f) return -1;
    char word[8]{};
    bool any = fgets(word, sizeof word, f);
    return pclose(f) || !any ? -1 : !strncmp(word, "yes", 3);
  }

  using Clock = std::chrono::steady_clock;
  static constexpr auto fresh = std::chrono::milliseconds(250);

  Locked() {
    worker = std::thread([this] {
      std::unique_lock l(m);
      while (true) {
        wake.wait(l, [this] { return stop || hurry || (asked && Clock::now() >= next); });
        if (stop) return;
        asked = hurry = false;
        auto began = Clock::now();
        l.unlock();
        int said = logind ? hint() : 0;
        if (said < 0) logind = false; // a container: don't ask again
        bool locked = said > 0 || program();
        l.lock();
        on = locked, at = began, next = began + std::chrono::seconds(1);
      }
    });
  }
  ~Locked() {
    {
      std::lock_guard l(m);
      stop = true;
    }
    wake.notify_one();
    worker.join();
  }
  // The last answer, at most about a second old while someone keeps asking.
  bool now() {
    std::lock_guard l(m);
    asked = true;
    if (Clock::now() >= next) wake.notify_one();
    return on;
  }
  // Whether that answer is current. If not, it is asked for now.
  bool sure() {
    std::lock_guard l(m);
    if (Clock::now() - at <= fresh) return true;
    if (!hurry) hurry = true, wake.notify_one();
    return false;
  }

private:
  std::mutex m;
  std::condition_variable wake;
  bool on = false, asked = false, hurry = false, stop = false;
  bool logind = true;
  Clock::time_point next{}, at = Clock::now() - std::chrono::hours(1);
  std::thread worker;
};
