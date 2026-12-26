// This computer's own monitors, for a viewer that asks for one of them
// (core/live/src/monitors.rs). Read from xrandr, as the change of size is.
#pragma once
#include <algorithm>
#include <cstdio>
#include <map>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

struct Monitors {
  struct One {
    std::string id, name;
    int x = 0, y = 0;
    unsigned w = 0, h = 0;
  };
  static bool connector(const std::string &id) {
    return !id.empty() && id.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-") == id.npos;
  }
  static std::string run(const char *command) {
    std::unique_ptr<FILE, int (*)(FILE *)> in(popen(command, "r"), pclose);
    std::string text;
    char part[4096];
    for (size_t n; in && (n = fread(part, 1, sizeof part, in.get()));) text.append(part, n);
    if (!in || ferror(in.get()) || pclose(in.release())) return {};
    return text;
  }
  // The name a monitor gives itself: 13 letters behind 000000fc00 in its EDID.
  static std::map<std::string, std::string> names(const std::string &props) {
    std::map<std::string, std::string> all;
    std::istringstream in(props);
    std::string output, hex;
    auto take = [&] {
      std::string name;
      for (size_t i = 108; i + 36 <= hex.size() && i < 252; i += 36) { // four blocks of 18 bytes
        if (hex.compare(i, 10, "000000fc00")) continue;
        for (size_t at = i + 10; at < i + 36; at += 2) {
          auto c = char(strtol(hex.substr(at, 2).c_str(), nullptr, 16));
          if (c == '\n') break;
          if (c >= ' ' && c <= '~') name += c;
        }
      }
      while (name.ends_with(' ')) name.pop_back();
      if (!name.empty()) all[output] = name;
      hex.clear();
    };
    bool edid = false;
    for (std::string line; std::getline(in, line);) {
      if (!line.starts_with('\t') && !line.starts_with(' ')) take(), output = line.substr(0, line.find(' ')), edid = false;
      else if (line.find("EDID:") != line.npos) edid = true;
      else if (edid) {
        auto from = line.find_first_not_of(" \t");
        if (from == line.npos || line.find_first_not_of("0123456789abcdef", from) != line.npos) edid = false;
        else hex += line.substr(from);
      }
    }
    return take(), all;
  }
  // The primary one first. Those that show the same count once.
  static std::vector<One> read(const std::string &active, const std::string &props) {
    std::vector<One> all;
    auto known = names(props);
    std::istringstream in(active);
    for (std::string line; std::getline(in, line);) {
      One m;
      char id[64];
      if (sscanf(line.c_str(), " %*d: %63s %u/%*ux%u/%*u%d%d", id, &m.w, &m.h, &m.x, &m.y) != 5) continue;
      m.id = id;
      m.id.erase(0, m.id.find_first_not_of('+')); // set by itself, not by a person
      bool primary = m.id.starts_with('*');
      if (primary) m.id.erase(0, 1);
      m.name = known.contains(m.id) ? known[m.id] : m.id;
      if (std::any_of(all.begin(), all.end(), [&](auto &o) { return o.x == m.x && o.y == m.y && o.w == m.w && o.h == m.h; })) continue;
      all.insert(primary ? all.begin() : all.end(), m);
    }
    return all;
  }
  static std::vector<One> now() {
    return read(run("timeout 2 xrandr --current --listactivemonitors 2>/dev/null"), run("timeout 2 xrandr --current --props 2>/dev/null"));
  }
  // What the first output that shows something shows, and how many do.
  struct Mode {
    std::string output, mode, rate;
    int shown = 0;
  };
  static Mode mode(const std::string &current) {
    Mode all;
    std::istringstream in(current);
    std::string output, named, last; // the last one counted: some list a mode twice
    for (std::string line; std::getline(in, line);) {
      std::istringstream words(line);
      std::string first, word;
      words >> first;
      if (!line.starts_with(' ')) output = first;
      else while (words >> word)
        if (auto star = word.find('*'); star != word.npos && output != last)
          if (last = output; !all.shown++) all.output = output, all.mode = first, all.rate = word.substr(0, star), named = line;
    }
    // A person can call a mode anything. One with a blank or a quote is given back by its size only.
    std::istringstream words(named);
    std::string rate;
    words >> output >> rate;
    if (!isdigit(rate[0]) || all.mode.find('\'') != output.npos) all.mode = all.rate = "";
    return all;
  }
  static Mode mode() { return mode(run("timeout 2 xrandr --current 2>/dev/null")); }
  static std::string text(const std::vector<One> &all) {
    std::string out;
    for (auto &m : all)
      out += m.id + "\t" + m.name + "\t" + std::to_string(m.x) + "\t" + std::to_string(m.y) + "\t" + std::to_string(m.w) + "\t" + std::to_string(m.h) + "\n";
    return out;
  }
};
