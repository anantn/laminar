#pragma once
#include "note.h"
#include <windows.h>
#include <dwmapi.h>
#include <cstdio>
#include <stdexcept>
#include <vector>

namespace window_placement {
inline bool same(const WINDOWPLACEMENT &a, const WINDOWPLACEMENT &b) {
  return a.showCmd == b.showCmd &&
         (a.showCmd != SW_SHOWMINIMIZED || !((a.flags ^ b.flags) & WPF_RESTORETOMAXIMIZED)) &&
         EqualRect(&a.rcNormalPosition, &b.rcNormalPosition);
}
inline WINDOWPLACEMENT atHome(WINDOWPLACEMENT p, POINTL oldOrigin, POINTL newOrigin) {
  OffsetRect(&p.rcNormalPosition, newOrigin.x - oldOrigin.x, newOrigin.y - oldOrigin.y);
  return p;
}
inline bool placement(HWND w, WINDOWPLACEMENT &p) {
  p.length = sizeof(p);
  return GetWindowPlacement(w, &p);
}
inline bool answers(HWND w) {
  return !IsHungAppWindow(w) && SendMessageTimeoutW(w, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 40, nullptr);
}
template <class F> bool apply(HWND w, WINDOWPLACEMENT p, F go) {
  // Change the restore rectangle first. A maximized window otherwise stays
  // maximized on its previous monitor. Never use SW_RESTORE or SW_MINIMIZE.
  if (p.showCmd == SW_SHOWMAXIMIZED) {
    auto normal = p;
    normal.showCmd = SW_SHOWNOACTIVATE;
    if (!go() || !SetWindowPlacement(w, &normal))
      return false;
  } else {
    p.showCmd = p.showCmd == SW_SHOWMINIMIZED ? SW_SHOWMINNOACTIVE : SW_SHOWNOACTIVATE;
  }
  return go() && SetWindowPlacement(w, &p);
}
inline bool apply(HWND w, WINDOWPLACEMENT p) {
  return apply(w, p, [] { return true; });
}

// Monitor numbers here index the *original journal's device paths*, never
// Windows display numbers. A temporary phone has no such index.
constexpr UINT phone = UINT_MAX;
struct Position {
  UINT monitor = phone;
  WINDOWPLACEMENT relative{};
  bool matches(const Position &other) const {
    return monitor == other.monitor && same(relative, other.relative);
  }
};

struct Window {
  HWND hwnd;
  DWORD pid, thread;
  FILETIME birth;
  wchar_t image[512];
  UINT kind;
  Position home, attached;

  bool identify() {
    thread = GetWindowThreadProcessId(hwnd, &pid);
    if (!thread || pid == GetCurrentProcessId())
      return false;
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    DWORD n = ARRAYSIZE(image);
    FILETIME exit, kernel, user;
    bool ok = process && QueryFullProcessImageNameW(process, 0, image, &n) &&
              GetProcessTimes(process, &birth, &exit, &kernel, &user);
    if (process)
      CloseHandle(process);
    if (!ok) {
      fprintf(stderr, "Window pid=%lu inaccessible, skipping\n", pid);
      return false;
    }
    // Not its title: a browser's changes with every page, and its window was then left
    // where the monitors' change had put it.
    wchar_t name[256]{};
    int length = GetClassNameW(hwnd, name, ARRAYSIZE(name));
    kind = 2166136261u;
    for (int i = 0; i < length; ++i)
      kind = (kind ^ name[i]) * 16777619u;
    return true;
  }
  bool sameOwner(const Window &other) const {
    return hwnd == other.hwnd && pid == other.pid && thread == other.thread &&
           !CompareFileTime(&birth, &other.birth) && !_wcsicmp(image, other.image) &&
           kind == other.kind;
  }
  bool alive() const {
    Window now{};
    now.hwnd = hwnd;
    return IsWindowVisible(hwnd) && now.identify() && sameOwner(now);
  }
  void preserveMove(const Position &now) {
    // Only compare while the session layout is intact. After removal,
    // Windows itself may place the window on another physical display.
    if (attached.relative.length && now.relative.length && now.monitor != phone &&
        !attached.matches(now))
      home = now;
    attached = {};
  }
};

inline void restoreCursor(POINT saved) {
  POINT now{};
  if (!GetCursorPos(&now) ||
      ((now.x != saved.x || now.y != saved.y) && !SetCursorPos(saved.x, saved.y)))
    fprintf(stderr, "Cursor restore failed error=%lu\n", GetLastError());
}

// Windows knows both rectangles even when the program doesn't answer. A maximized
// window can change monitors without changing its normal rectangle.
struct Place {
  RECT rect{};
  WINDOWPLACEMENT p{};
  bool read(HWND w) { return GetWindowRect(w, &rect) && placement(w, p); }
  bool matches(const Place &other) const {
    return EqualRect(&rect, &other.rect) && same(p, other.p) && p.flags == other.p.flags &&
           p.ptMinPosition.x == other.p.ptMinPosition.x && p.ptMinPosition.y == other.p.ptMinPosition.y &&
           p.ptMaxPosition.x == other.p.ptMaxPosition.x && p.ptMaxPosition.y == other.p.ptMaxPosition.y;
  }
};
struct Late {
  Window item;
  WINDOWPLACEMENT want;
  Place left;
  ULONGLONG since = 0; // answers since then, and hasn't moved
  bool steady = false; // from here on only a person or its program moves it
  int tries = 0;

  bool held() const {
    GUITHREADINFO info{};
    info.cbSize = sizeof(info);
    if (GetGUIThreadInfo(item.thread, &info) &&
        (info.hwndMoveSize == item.hwnd || GetAncestor(info.hwndCapture, GA_ROOT) == item.hwnd))
      return true;
    POINT p;
    if (!GetCursorPos(&p))
      return true;
    // Leave the desktop's button presses for the icon watcher.
    if (GetAncestor(WindowFromPoint(p), GA_ROOT) != item.hwnd)
      return false;
    for (int key : {VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2})
      if (GetAsyncKeyState(key) & 0x8000)
        return true;
    return false;
  }
};

struct Desktop {
  POINT cursor{};
  BOOL hasCursor{};
  std::vector<Window> windows;

  template <class Config>
  static Position locate(HWND w, const Config &original, const Config &active) {
    Position pos{};
    auto m = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
    if (!m || !placement(w, pos.relative))
      return {};
    for (size_t i = 0; i < active.names.size(); ++i) {
      auto origin = active.source(i).position;
      if (MonitorFromPoint({origin.x, origin.y}, MONITOR_DEFAULTTONULL) != m)
        continue;
      if (original.containsTarget(active.names[i]))
        pos.monitor = UINT(original.index(active.names[i]));
      pos.relative = atHome(pos.relative, origin, {});
      break;
    }
    return pos;
  }
  template <class Config>
  bool remember(HWND w, const Config &original, const Config &active) {
    if (!IsWindowVisible(w) || w == GetDesktopWindow() || w == GetShellWindow() ||
        GetAncestor(w, GA_ROOT) != w || (GetWindowLongPtrW(w, GWL_STYLE) & WS_CHILD))
      return false;
    wchar_t cls[64]{};
    GetClassNameW(w, cls, ARRAYSIZE(cls));
    if (!wcscmp(cls, L"Shell_TrayWnd") || !wcscmp(cls, L"Shell_SecondaryTrayWnd") ||
        !wcscmp(cls, L"WorkerW") || !wcscmp(cls, L"Progman"))
      return false;
    DWORD cloaked = 0;
    if (SUCCEEDED(DwmGetWindowAttribute(w, DWMWA_CLOAKED, &cloaked, sizeof(cloaked))) && cloaked)
      return false;
    Window item{};
    item.hwnd = w;
    item.home = locate(w, original, active);
    if (item.home.monitor == phone || !item.identify())
      return false;
    for (auto &existing : windows)
      if (existing.sameOwner(item))
        return false;
    windows.push_back(item);
    return true;
  }
  template <class Config> void capture(const Config &original, const Config &active, DWORD only = 0) {
    struct Inventory {
      Desktop &self;
      const Config &original, &active;
      DWORD only;
      static BOOL CALLBACK visit(HWND w, LPARAM arg) {
        auto &i = *reinterpret_cast<Inventory *>(arg);
        DWORD pid{};
        GetWindowThreadProcessId(w, &pid);
        if (!i.only || pid == i.only)
          i.self.remember(w, i.original, i.active);
        return TRUE;
      }
    } inventory{*this, original, active, only};
    if (!EnumWindows(Inventory::visit, reinterpret_cast<LPARAM>(&inventory)))
      throw std::runtime_error("Window inventory");
  }
  // During a session: the windows that went to another monitor with a change of ours. One that
  // doesn't answer waits for the end of the session. After the first change (not `first`) a
  // window on the viewer's display is there because somebody put it there.
  template <class Config> void keep(const Config &original, const Config &active, bool first) const {
    unsigned back = 0;
    for (auto &w : windows) {
      if (!w.alive())
        continue;
      auto now = locate(w.hwnd, original, active).monitor;
      if (now == w.home.monitor || (now == phone && !first) || !answers(w.hwnd))
        continue;
      auto p = atHome(w.home.relative, {}, active.source(active.index(original.names.at(w.home.monitor))).position);
      p.flags &= ~WPF_ASYNCWINDOWPLACEMENT;
      back += apply(w.hwnd, p);
    }
    if (back)
      note("%u windows kept on their monitors\n", back);
  }
  template <class Config> std::vector<Late> restore(const Config &original, const Config &active) const {
    unsigned back = 0, skipped = 0;
    std::vector<Late> late;
    // Programs are busy just after the monitors changed, and one that doesn't answer would hold
    // us up. So it gets its turn again after the others, for up to a second in all.
    const auto until = GetTickCount64() + 1000;
    std::vector<const Window *> left, busy;
    for (auto &item : windows)
      left.push_back(&item);
    for (; !left.empty(); left.swap(busy), busy.clear()) {
      for (auto *w : left) {
        auto &item = *w;
        if (!item.alive() || item.home.matches(locate(item.hwnd, original, active)))
          continue;
        auto &path = original.names.at(item.home.monitor);
        auto origin = active.source(active.index(path)).position;
        auto p = atHome(item.home.relative, {}, origin);
        // Keep placement cross-queue. WPF_ASYNCWINDOWPLACEMENT runs the
        // maximize on the owner's queue and can activate a background app.
        p.flags &= ~WPF_ASYNCWINDOWPLACEMENT;
        if (!answers(item.hwnd)) {
          if (GetTickCount64() < until) {
            busy.push_back(w);
            continue;
          }
        } else if (!apply(item.hwnd, p)) {
          note("Window pid=%lu not put back, error=%lu\n", item.pid, GetLastError());
          ++skipped;
          continue;
        } else if (item.home.matches(locate(item.hwnd, original, active))) {
          ++back;
          continue;
        }
        Place here;
        if (here.read(item.hwnd))
          late.push_back({item, p, here});
        else {
          note("Window pid=%lu not put back: cannot read its place\n", item.pid);
          ++skipped;
        }
      }
      if (!busy.empty())
        Sleep(20);
    }
    note("%u windows put back, %u skipped, %zu to try later, of %zu\n", back, skipped, late.size(), windows.size());
    if (hasCursor)
      restoreCursor(cursor);
    return late;
  }
};
} // namespace window_placement
