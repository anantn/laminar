// Which monitors the viewer can choose, and the one that belongs to the session.
#pragma once
#include "../monitors.h"
#include "../screens.h"
#include "apps.h"
#include "layout.h"
#include "beside.h"

static const char *beside = nullptr;

struct Screens : Return, Layout {
  StartIn *apps = nullptr;
  const bool portal;
  bool reopen = false;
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
  ~Screens() { stay(); back(); }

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
    if (until <= std::chrono::steady_clock::now()) {
      back();
      // Closing the clipboard session hands the last copy to Mutter.
      if (own && (reopen || (own->clip && !Portal::asks))) own.reset();
    } else if (extra || !display.empty()) backLater([this] { back(); });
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
      if (!beside && !managed) {
        own->clip = live_clip_portal(live, own->enabled);
        own->listen();
      }
    }
    if (!previous && !beside && (direct || managed) && live_clipboard(live, getenv("WAYLAND_DISPLAY") ?: "wayland-0") < 0)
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
    if (direct ? !hypr() || workspace() <= 0 : !own->displayGranted()) return 2;
    if (!direct && !gnome()) return 3;
    return before.size() == 1 && all.size() == 1 ? 7 : 3;
  }
  void back() {
    if (apps) apps->back(true);
    if (!restore.now()) fprintf(stderr, "Could not restore the monitors\n");
    if (!remove.now()) fprintf(stderr, "Could not remove the display\n");
    extra.reset();
    display.clear();
    focus.clear();
    std::lock_guard lock(mutex);
    held.clear();
  }
  bool make(const Settings &s, int hz) {
    if (restore.pid > 0 || extra || (s.phone_session == 2 && !display.empty())) back();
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
      display = "LAMINAR-" + std::to_string(getpid());
      std::string undo = "/usr/bin/hyprctl output remove " + display + " >/dev/null";
      if (s.phone_session == 2) {
        auto id = workspace();
        if (id <= 0) return false;
        focus = "/usr/bin/hyprctl dispatch 'hl.dsp.focus({workspace=\"" + std::to_string(id) + "\"})' >/dev/null";
        undo += "; " + focus;
      }
      if (Desk().find(display) || !remove.promise(undo, "/usr/bin/hyprctl output create headless " + display + " >/dev/null; ")) return false;
      for (int i = 0; i < 40 && !Desk().find(display); ++i) usleep(20000);
    }
    auto mode = std::to_string(s.width) + "x" + std::to_string(s.height);
    auto cmd = "/usr/bin/hyprctl eval 'hl.monitor({output=\"" + display + "\",mode=\"" + mode + "@" + std::to_string(hz) + "\",position=\"auto\",scale=" +
               (s.scale >= 2 ? "2" : "1") + "})' >/dev/null";
    if (system(cmd.c_str())) return false;
    for (int i = 0; i < 40; ++i) {
      Desk desk;
      if (auto o = desk.find(display); o && o->w == s.width && o->h == s.height) return true;
      usleep(20000);
    }
    return false;
  }
};
