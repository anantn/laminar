#pragma once
// The scaling ("Make everything bigger") of one display, set the way the
// Settings app does: DisplayConfigSetDeviceInfo with the undocumented
// DPI-scale requests, in steps relative to the display's recommended one.
// Only for our virtual display: the real monitors' scaling is left alone.
#include <windows.h>
#include <cstdio>
#include <vector>

namespace scale {
constexpr int GET = -3, SET = -4;
struct Get {
  DISPLAYCONFIG_DEVICE_INFO_HEADER header;
  INT32 minimum, current, maximum;
};
struct Set {
  DISPLAYCONFIG_DEVICE_INFO_HEADER header;
  INT32 relative;
};
// The steps Windows offers, in percent.
constexpr unsigned STEPS[] = {100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500};

inline int step(unsigned percent) {
  for (int i = 0; i < int(std::size(STEPS)); i++)
    if (STEPS[i] == percent) return i;
  return -1;
}

// The source of the display showing `monitor`.
inline bool source(HMONITOR monitor, LUID &adapter, UINT32 &id) {
  MONITORINFOEXW info{};
  info.cbSize = sizeof(info);
  if (!GetMonitorInfoW(monitor, &info)) return false;
  UINT32 n = 0, m = 0;
  if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &n, &m)) return false;
  std::vector<DISPLAYCONFIG_PATH_INFO> paths(n);
  std::vector<DISPLAYCONFIG_MODE_INFO> modes(m);
  if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &n, paths.data(), &m, modes.data(), nullptr)) return false;
  for (UINT32 i = 0; i < n; i++) {
    DISPLAYCONFIG_SOURCE_DEVICE_NAME name{};
    name.header = {DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, sizeof(name), paths[i].sourceInfo.adapterId,
                   paths[i].sourceInfo.id};
    if (!DisplayConfigGetDeviceInfo(&name.header) && !wcscmp(name.viewGdiDeviceName, info.szDevice)) {
      adapter = paths[i].sourceInfo.adapterId;
      id = paths[i].sourceInfo.id;
      return true;
    }
  }
  return false;
}

// The display's scaling in percent, or 0 if unknown.
inline unsigned get(HMONITOR monitor) {
  Get g{};
  if (!source(monitor, g.header.adapterId, g.header.id)) return 0;
  g.header.type = DISPLAYCONFIG_DEVICE_INFO_TYPE(GET);
  g.header.size = sizeof(g);
  if (DisplayConfigGetDeviceInfo(&g.header)) return 0;
  int recommended = -g.minimum, i = recommended + g.current;
  return i >= 0 && i < int(std::size(STEPS)) ? STEPS[i] : 0;
}

// Check the display's scaling, or the largest step Windows allows below it:
// Windows caps a display's scaling by its size (a phone's 2532x1170 stops
// short of 200%). Without permission to apply, a needed change returns 0.
inline unsigned fit(HMONITOR monitor, unsigned percent, bool apply) {
  Get g{};
  if (!source(monitor, g.header.adapterId, g.header.id) || step(percent) < 0) return 0;
  g.header.type = DISPLAYCONFIG_DEVICE_INFO_TYPE(GET);
  g.header.size = sizeof(g);
  if (DisplayConfigGetDeviceInfo(&g.header)) return 0;
  int recommended = -g.minimum, relative = step(percent) - recommended;
  relative = relative > g.maximum ? g.maximum : relative < g.minimum ? g.minimum : relative;
  if (relative != g.current) {
    if (!apply) return 0;
    Set s{};
    s.header = g.header;
    s.header.type = DISPLAYCONFIG_DEVICE_INFO_TYPE(SET);
    s.header.size = sizeof(s);
    s.relative = relative;
    if (DisplayConfigSetDeviceInfo(&s.header)) return 0;
  }
  return get(monitor);
}
} // namespace scale
