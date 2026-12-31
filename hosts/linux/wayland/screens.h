// Which monitors the viewer can choose, and the one that belongs to the session.
#pragma once
#include "../monitors.h"
#include "../reach.h"
#include "../screens.h"
#include "apps.h"
#include "layout.h"
#include "beside.h"

static const char *beside = nullptr;
static bool viewOnly = false;

struct Screens : Return, Layout {
  StartIn *apps = nullptr;
  const bool portal;
  bool reopen = false, granted = false;
  bool direct = false, managed = false, failed = false, safe = false;
  std::unique_ptr<Portal> own, extra;
  std::vector<Monitors::One> all;
  std::unique_ptr<Desk> desk;
  // The engine can ask from another thread, including after a long wait in
  // live_open. Only the names granted by the portal survive a change of mode.
  static inline std::mutex mutex;
  static inline std::string preferred, held;
  static inline std::vector<std::string> allowed;
  explicit Screens(bool portal, const std::string &want) : portal(portal) { preferred = beside ? beside : want; }
  ~Screens() { stay(); if (!waiting()) back(); }
  bool waiting() const { return !focus.empty() && Rules::inactive(); }

  // The host and both helpers may have been killed together. Give a
  // surviving helper time to finish before reading the rules ourselves.
  static bool recover() {
    Desk desk;
    if (!desk.d) return false;
    auto start = std::chrono::steady_clock::now();
    bool reloaded = false;
    std::vector<std::string> old;
    for (;;) {
      bool monitor = false, active = false;
      old.clear();
      for (auto &o : desk.outputs) {
        auto &id = o->id;
        if (id.empty() || id == "FALLBACK") continue;
        if (!id.starts_with("LAMINAR-") || id.size() == 8 || id.find_first_not_of("0123456789", 8) != id.npos) {
          monitor = true;
          continue;
        }
        auto pid = strtol(id.c_str() + 8, nullptr, 10);
        if (pid != getpid() && Programs::program(pid).ends_with("/laminar-wayland")) active = true;
        else old.push_back(id);
      }
      if (old.empty() && (monitor || active)) return true;
      if (!old.empty() && Rules::inactive()) {
        if (!desk.turn(250)) return false;
        start = std::chrono::steady_clock::now();
        continue;
      }
      auto elapsed = std::chrono::steady_clock::now() - start;
      if (!reloaded && elapsed >= std::chrono::milliseconds(1500)) {
        Desktop::request("reload");
        reloaded = true;
      }
      if (reloaded && monitor)
        for (auto &id : old) Desktop::request("output remove " + id);
      if (elapsed > std::chrono::seconds(3) || !desk.turn(100)) break;
    }
    return old.empty(); // no monitor at all: physical() waits for one, as always
  }

  static std::vector<Monitors::One> now(const Desk &desk) {
    std::vector<Monitors::One> found;
    for (auto &o : desk.outputs) {
      if (o->id.empty() || (beside && o->id != beside)) continue;
      if (!allowed.empty() && std::find(allowed.begin(), allowed.end(), o->id) == allowed.end()) continue;
      auto [w, h] = o->pixels();
      found.push_back({o->id, o->id, o->x, o->y, w, h});
    }
    auto first = std::find_if(found.begin(), found.end(), [](auto &m) { return preferred.empty() ? !m.x && !m.y : m.id == preferred; });
    if (first != found.end()) std::rotate(found.begin(), first, first + 1);
    else if (!preferred.empty()) found.clear();
    return found;
  }
  static size_t tell(char *out, size_t size) {
    std::lock_guard lock(mutex);
    auto list = held.empty() ? Monitors::text(now(Desk())) : held;
    auto n = std::min(size, list.size());
    memcpy(out, list.data(), n);
    return n;
  }
  void depart() {
    if (timer.joinable()) return; // the next viewer left before admission
    auto done = [this] {
      back();
      // Closing the clipboard session hands the last copy to Mutter.
      if (own && (reopen || (own->clip && !Portal::asks))) own.reset();
    };
    if (until <= std::chrono::steady_clock::now() && !waiting()) done();
    else if (own && own->shared) {
      // While live_open waits, the other window still sends its input here.
      timer = std::jthread([this, done](std::stop_token stop) {
        while (!stop.stop_requested() && std::chrono::steady_clock::now() < until && own->turn())
          sd_bus_wait(own->bus, 10'000);
        if (!stop.stop_requested()) done();
      });
    } else if (extra || !display.empty() || (own && own->clip)) backLater(done, focus.empty() ? nullptr : Rules::inactive);
  }
  bool physical(Live *live) {
    auto previous = std::move(desk);
    desk = std::make_unique<Desk>();
    direct = !portal && desk->lacks().empty();
    managed = desk->dataControl;
    before.clear();
    safe = remember(*desk);
    // The portal's size limits absolute input. Mutter can also retire
    // the node on a mode change without closing the session.
    if (own && previous && !beside && !Portal::asks) {
      for (auto &s : own->screens) {
        auto was = previous->find(s.id), now = desk->find(s.id);
        if (!was || !now || was->geometry() != now->geometry()) reopen = true;
      }
    }
    if (!direct && (!own || reopen || !own->turn())) {
      own = std::make_unique<Portal>();
      if (!(beside ? Beside::take(*own, beside) : own->open(managed))) return false;
      reopen = false;
      // KWin names its outputs. Mutter gives each a fresh mapping id and
      // identifies the monitor by its position on the desktop.
      for (auto &s : own->screens)
        if (!desk->find(s.id) || s.id.empty())
          for (auto &o : desk->outputs)
            if (s.x == o->x && s.y == o->y) { s.id = o->id; break; }
      if (!beside && !Beside::offer(*own)) return false;
      if (!beside && !viewOnly && !managed) {
        own->clip = live_clip_portal(live, own->enabled);
        own->listen();
      }
    }
    Reach::watchOnly = !direct && !beside && !viewOnly && own->watchOnly;
    if (!previous && !beside && !viewOnly && (direct || managed) && live_clipboard(live, getenv("WAYLAND_DISPLAY") ?: "wayland-0") < 0)
      fprintf(stderr, "No clipboard\n");
    std::lock_guard lock(mutex);
    allowed.clear();
    if (own) for (auto &s : own->screens) allowed.push_back(s.id);
    all = now(*desk);
    return !all.empty();
  }
  int choices() {
    if (beside || !safe || std::exchange(failed, false)) return 2;
#ifndef HAVE_LIBEI
    if (!direct) return 2;
#endif
    // Only the timer may use or close the portal until stay() joins it.
    if (!direct && !timer.joinable()) granted = own->displayGranted();
    if (direct ? !desk->management || !hypr() || workspace() <= 0 : !granted) return 2;
    if (!direct && !gnome()) return 3;
    return before.size() == 1 && all.size() == 1 ? 7 : 3;
  }
  void back() {
    if (apps) apps->back(true);
    // On lock or a crash Mutter removes the viewer's screen itself.
    // Applying the old layout then can crash GNOME Shell (Mutter 51.2).
    if (extra && restore.to >= 0 && extra->turn()) write(restore.to, "+", 1);
    if (!restore.now()) fprintf(stderr, "Could not restore the monitors\n");
    if (!remove.now()) fprintf(stderr, "Could not remove the display\n");
    extra.reset();
    display.clear();
    focus.clear();
    std::lock_guard lock(mutex);
    held.clear();
  }
  bool make(const Settings &s, int hz) {
    bool only = s.phone_session == 2;
    if (extra || (!display.empty() && only != !focus.empty())) back();
    {
      std::lock_guard lock(mutex);
      held = Monitors::text(all);
    }
    if (!direct) {
      // Mutter retires the original PipeWire node when its output goes off.
      if (s.phone_session == 2) reopen = true;
      extra = std::make_unique<Portal>();
      return extra->open(managed, false, true);
    }
    if (display.empty()) {
      if (only && Rules::inactive()) return false;
      display = "LAMINAR-" + std::to_string(getpid());
      std::string undo = "/usr/bin/hyprctl output remove " + display + " >/dev/null";
      if (only) {
        auto id = workspace();
        if (id <= 0) return false;
        focus = "/usr/bin/hyprctl dispatch 'hl.dsp.focus({workspace=\"" + std::to_string(id) + "\"})' >/dev/null";
        // This shell outlives both the host and the display helper.
        undo = "if ! /usr/bin/hyprctl monitors | grep -q '^Monitor " + before.front() +
               " '; then "
               "while [ \"$(loginctl show-session \"$(loginctl show-user \"$(id -u)\" -p Display --value 2>/dev/null)\" -p Active --value 2>/dev/null)\" = no ] "
               "&& [ -S \"$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock\" ]; do sleep .25; done; "
               "/usr/bin/hyprctl reload >/dev/null; fi; " + undo + "; " + focus;
      }
      if (Desk().find(display) || !remove.promise(undo, "/usr/bin/hyprctl output create headless " + display + " >/dev/null; ")) return false;
      for (int i = 0; i < 40 && !Desk().find(display); ++i) usleep(20000);
      const char *own = only ? before.front().c_str() : "";
      auto hold = [&] { execl("/proc/self/exe", "laminar-screen", "--hold-display", display.c_str(), own, nullptr); };
      if (!restore.start(remove.to, hold, true)) return false;
    }
    return set({s.width, s.height, s.scale >= 2 ? 2 : 1, hz});
  }
};
