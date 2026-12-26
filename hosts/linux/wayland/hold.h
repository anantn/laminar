// A hidden pointer alone can be a film or somebody typing. A game also
// keeps it in one place through several moves, away from the edges.
#pragma once
#include "desktop.h"
#include <atomic>
#include <thread>

struct Hold {
  bool hidden = false, locked = false;
  int seenX = -1, seenY = -1;
  double dx = 0, dy = 0;
  unsigned tries = 0;
  uint64_t first = 0, last = 0, away = 0;
  int left = 0, top = 0;
  std::atomic<uint64_t> ask{}, done{};
  double x = 0, y = 0;
  std::thread worker;

  // KWin drops the position along with the picture. Hyprland can keep
  // reporting the old one at an edge. Check once with the desktop itself.
  void check(bool hypr, int ox, int oy) {
    left = ox, top = oy;
    worker = std::thread([this, hypr] {
      for (uint64_t n = 0;;) {
        ask.wait(n);
        if ((n = ask.load()) == UINT64_MAX) return;
        auto pos = hypr ? Desktop::hyprland("local p=hl.get_cursor_pos() return p.x..' '..p.y")
                        : Desktop::kwin("report(workspace.cursorPos.x+' '+workspace.cursorPos.y);");
        if (sscanf(pos.c_str(), "%lf %lf", &x, &y) != 2) x = y = -1e9;
        done = n;
      }
    });
  }
  ~Hold() {
    if (!worker.joinable()) return;
    ask = UINT64_MAX, ask.notify_one(), worker.join();
  }
  void motion(double x, double y) {
    if (!hidden || (!x && !y)) return;
    auto now = live_clock();
    if (!locked) {
      if (now - last > 400'000'000) tries = 0, dx = dy = 0;
      if (!tries++) first = now;
      dx += x, dy += y;
    }
    last = now;
  }
  void observe(bool clear, int px, int py, int w, int h) {
    auto now = live_clock();
    bool same = px == seenX && py == seenY;
    // Hyprland can show the step for a frame before the pointer goes
    // back. Chromium can keep it hidden after release until the next
    // move. After a pause let the viewer move freely until we know again.
    if (same) away = 0;
    else if (!away) away = now;
    if (!clear || px < 4 || py < 4 || px >= w - 4 || py >= h - 4 ||
        (away && now - away > 150'000'000) || now - last > (locked ? 1'500'000'000 : 400'000'000))
      locked = false, tries = 0, dx = dy = 0;
    if (!tries) seenX = px, seenY = py, away = 0;
    else if (!locked && same && tries >= 3 && last - first >= 40'000'000 &&
             now - first >= 120'000'000 && std::max(std::abs(dx), std::abs(dy)) >= 12) {
      if (!worker.joinable()) locked = true;
      else if (done == first) {
        locked = std::abs(x - left - px) <= 1 && std::abs(y - top - py) <= 1;
        if (!locked) tries = 0, dx = dy = 0;
      } else if (ask != first) ask = first, ask.notify_one();
    }
    hidden = clear;
  }
};
