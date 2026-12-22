// This PC's own monitors, for a viewer that asks for one of them
// (core/live/src/monitors.rs).
#pragma once
#include "topology.h"
#include <atomic>
#include <cstring>
#include <mutex>
#include <string>

namespace monitors {
struct Monitor {
  std::string id, name;
  RECT r{};
};
inline std::string utf8(const wchar_t *s) {
  int n = WideCharToMultiByte(CP_UTF8, 0, s, -1, nullptr, 0, nullptr, nullptr);
  std::string out(n > 0 ? n - 1 : 0, 0);
  if (n > 1) WideCharToMultiByte(CP_UTF8, 0, s, -1, out.data(), n, nullptr, nullptr);
  return out;
}
// A device path is the same after a restart, but too long to send.
inline std::string id(const std::wstring &path) {
  uint64_t h = 14695981039346656037ull; // FNV-1a
  for (wchar_t c : path) h = (h ^ towlower(c)) * 1099511628211ull;
  char text[17];
  snprintf(text, sizeof text, "%016llx", static_cast<unsigned long long>(h));
  return text;
}
// Made for a viewer by the display driver, for us (SMK) or by another program with the same driver (SDD).
inline bool made(const std::wstring &path) {
  return wcsstr(path.c_str(), L"DISPLAY#SMK") || wcsstr(path.c_str(), L"DISPLAY#SDD");
}
// The primary one first. Clones count once, and a display made for a viewer not at all.
inline std::vector<Monitor> list(const ccd::Config &c) {
  std::vector<Monitor> all;
  for (size_t i = 0; i < c.names.size(); ++i) {
    if (made(c.names[i])) continue;
    auto &s = c.source(i);
    auto &t = c.paths[i].targetInfo;
    DISPLAYCONFIG_TARGET_DEVICE_NAME n{};
    n.header = {DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, sizeof(n), t.adapterId, t.id};
    if (DisplayConfigGetDeviceInfo(&n.header)) n = {};
    RECT r{s.position.x, s.position.y, s.position.x + LONG(s.width), s.position.y + LONG(s.height)};
    if (std::any_of(all.begin(), all.end(), [&](auto &m) { return EqualRect(&m.r, &r); })) continue;
    Monitor m{id(c.names[i]), utf8(n.monitorFriendlyDeviceName), r};
    all.insert(i == c.primary() ? all.begin() : all.end(), std::move(m));
  }
  return all;
}
// While the viewer's display stands there, the list from before it.
inline std::mutex lock;
inline std::string kept;
inline bool keep = false;
inline std::string text() {
  std::string out;
  ccd::attempt([&] {
    for (auto &m : list(ccd::query()))
      out += m.id + "\t" + m.name + "\t" + std::to_string(m.r.left) + "\t" + std::to_string(m.r.top) + "\t" +
             std::to_string(m.r.right - m.r.left) + "\t" + std::to_string(m.r.bottom - m.r.top) + "\n";
  });
  return out;
}
inline void hold(bool on) {
  std::lock_guard l(lock);
  if (on && !keep) kept = text();
  keep = on;
}
inline size_t tell(char *out, size_t size) {
  std::lock_guard l(lock);
  auto now = keep ? kept : text();
  size_t n = std::min(size, now.size());
  memcpy(out, now.data(), n);
  return n;
}
// The one a session shows, or the primary one unless it may be no other.
inline HMONITOR find(const std::string &wanted, bool noOther = false) {
  if (!wanted.empty()) {
    HMONITOR found = nullptr;
    ccd::attempt([&] {
      for (auto &m : list(ccd::query()))
        if (m.id == wanted) found = MonitorFromPoint({m.r.left, m.r.top}, MONITOR_DEFAULTTONULL);
    });
    if (found) return found;
    if (noOther) throw std::runtime_error("The monitor is gone");
  }
  return MonitorFromPoint({0, 0}, MONITOR_DEFAULTTOPRIMARY);
}
} // namespace monitors
