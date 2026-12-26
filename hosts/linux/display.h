// RandR 1.5 lets a part of the X screen be a monitor without an output.
// Put it to the right of the computer's monitors, or in their place.
#pragma once
#include <csignal>
#include <fcntl.h>
#include <utility>
#include "afterwards.h"
#include "monitors.h"

struct Outputs {
  unsigned w = 0, h = 0, maxW = 0, maxH = 0;
  bool real = false, several = false;
  std::string set, off, pan, still, origin, frame;
  static std::string size(unsigned x, unsigned y) { return std::to_string(x) + "x" + std::to_string(y); }

  // Keep the mode by its number. Two rates may have the same name and even
  // round to the same Hz. Leave layouts we can't put back alone.
  static Outputs read(const std::string &text) {
    Outputs all;
    std::istringstream in(text);
    std::string line;
    if (!std::getline(in, line) || sscanf(line.c_str(), "Screen %*d: %*[^,], current %u x %u, maximum %u x %u", &all.w, &all.h, &all.maxW, &all.maxH) != 4) return {};

    std::string current;
    bool mode = false, transform = false;
    for (; std::getline(in, line);) {
      if (line.empty() || line.starts_with(' ') || line.starts_with('\t')) {
        if (current.empty()) continue;
        if (line.starts_with("\tEDID:")) all.real = true;
        if (line.find("*current") != line.npos && line.find(current) != line.npos) mode = true;
        if (line.starts_with("\tTransform:")) {
          std::string b, c;
          std::getline(in, b), std::getline(in, c);
          std::istringstream matrix(line.substr(11) + " " + b + " " + c);
          for (int i = 0; i < 9; ++i) {
            double n;
            if (!(matrix >> n) || n != (i % 4 == 0)) return {};
          }
          transform = true;
        }
        continue;
      }
      if (!current.empty() && (!mode || !transform)) return {};
      current.clear();
      mode = transform = false;
      std::istringstream row(line);
      std::string id, state, area, number, way;
      row >> id >> state >> area;
      bool primary = area == "primary";
      if (primary) row >> area;
      if (area.starts_with('(')) continue; // off
      unsigned w, h, x, y, mmW, mmH;
      row >> number >> way;
      auto mm = line.rfind(") ");
      if (state != "connected" || !Monitors::connector(id) || sscanf(area.c_str(), "%ux%u+%u+%u", &w, &h, &x, &y) != 4 ||
          !number.starts_with("(0x") || !number.ends_with(')') || number.size() < 5 ||
          number.find_first_not_of("0123456789abcdef", 3) != number.size() - 1 ||
          (way != "normal" && way != "left" && way != "right" && way != "inverted") ||
          line.find(" " + way + " (") == line.npos || mm == line.npos || sscanf(line.c_str() + mm, ") %umm x %umm", &mmW, &mmH) != 2 ||
          line.find(" panning ") != line.npos) return {};
      current = number;
      all.several = !all.off.empty();
      all.real |= (mmW && mmH) || all.several;
      auto output = " --output " + id;
      all.set += output + " --mode " + number.substr(1, number.size() - 2) + " --pos " + size(x, y) + " --rotate " + way + (primary ? " --primary" : "");
      all.off += output + " --off";
      all.pan += output + " --pos " + size(x, y) + " --panning " + size(w, h) + "+" + std::to_string(x) + "+" + std::to_string(y);
      all.still += output + " --panning 0x0";
      if (x || y) all.origin += output + " --pos 0x0";
    }
    return !current.empty() && (!mode || !transform) ? Outputs{} : all;
  }
  static Outputs now() {
    auto all = read(Monitors::run("timeout 2 xrandr --current --verbose 2>/dev/null"));
    if (!all.real) return all;
    // RandR 1.5, with no monitors declared by somebody else.
    std::istringstream list(Monitors::run("timeout 2 xrandr --current --listmonitors 2>/dev/null"));
    std::string line;
    int n = 0;
    if (!std::getline(list, line) || sscanf(line.c_str(), "Monitors: %d", &n) != 1 || n < 1) return {};
    while (n-- > 0) if (!std::getline(list, line) || line.find(": +") == line.npos) return {};
    // Xlib only knows the dimensions at the time the connection opened.
    auto d = XOpenDisplay(nullptr);
    if (!d) return {};
    auto screen = DefaultScreenOfDisplay(d);
    if (screen->mwidth && screen->mheight) all.frame = " --fb " + size(all.w, all.h) + " --fbmm " + size(screen->mwidth, screen->mheight);
    XCloseDisplay(d);
    if (all.frame.empty() || system(("timeout 2 xrandr --current --dryrun" + all.frame + all.set + " >/dev/null 2>&1").c_str())) return {};
    return all;
  }
  int choices(bool nvidia, std::string_view wm) const {
    if (!w) return 2;
    if (!real) return 3; // the screen itself can take the viewer's size
    if (wm == "Xfwm4" || wm == "Metacity (Marco)") return 6;
    if (wm == "i3") return several ? 2 : 6; // Removing a display can hide its workspace.
    if (!wm.empty() && wm != "Openbox") return 2;
    return nvidia || maxW <= w ? 6 : 7;
  }
  // No separate display. A single monitor can take the viewer's size.
  int existing(int shown) {
    if (shown > 1) return 2;
    real = false;
    return 3;
  }

  bool give(Afterwards &guard, bool only, unsigned width, unsigned height) const {
    auto right = only ? width : w + width, bottom = only ? height : std::max(h, height);
    if (right > maxW || bottom > maxH) return false;
    auto mm = [](unsigned n) { return std::to_string(n) + "/" + std::to_string(n * 254 / 960); };
    auto whole = " --fb " + size(right, bottom);
    // Xorg can refuse a change of size while a monitor stands away from
    // the origin. Then line them up there first, keeping them on.
    auto change = [&](const std::string &from, const std::string &to) {
      auto cmd = "xrandr --current" + to;
      if (only || origin.empty()) return cmd;
      return "{ " + cmd + " 2>/dev/null || { xrandr --current" + from + origin + " && " + cmd + "; }; }";
    };
    auto give = change(frame, whole + (only ? off : pan)) + " && xrandr --current --setmonitor '*Laminar' " +
                mm(width) + "x" + mm(height) + "+" + std::to_string(only ? 0 : w) + "+0 none";
    std::string back = "xrandr --current --delmonitor Laminar 2>/dev/null; ";
    // An Exclusive resize mustn't light the monitors between sizes. Hold
    // the original promise until this change too has finished.
    if (guard.pid > 0) {
      Afterwards resize;
      return resize.promise(back + give, {}, guard.to) && resize.now();
    }
    if (!only) back += "xrandr --current" + whole + still + "; ";
    back += change(whole, frame + set) + " || xrandr --current" + frame + set + " || { xrandr --auto; exit 1; }";
    if (!only) return guard.promise(back, give + " && ");
    // Only a dead host needs help moving windows back. Keep this binary
    // on fd 3 so even an update cannot change what the helper runs.
    int exe = open("/proc/self/exe", O_PATH | O_CLOEXEC);
    if (exe < 0) return false;
    back += "; test -e /proc/" + std::to_string(getpid()) + "/exe || /proc/self/fd/3 --restore-windows";
    bool ok = guard.promise(back, give + " && ", exe);
    close(exe);
    return ok;
  }
};
