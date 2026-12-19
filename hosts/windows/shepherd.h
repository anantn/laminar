#pragma once
#include "note.h"
#include "transaction.h"
#include <dwmapi.h>
#include <map>
#include <set>

namespace window_placement {
inline WINDOWPLACEMENT center(WINDOWPLACEMENT p, const MONITORINFO &info) {
  // WINDOWPLACEMENT uses workspace coordinates, unlike SetWindowPos.
  auto a = info.rcWork;
  LONG width = a.right - a.left, height = a.bottom - a.top;
  auto &r = p.rcNormalPosition;
  LONG x = std::clamp(r.right - r.left, 1L, width);
  LONG y = std::clamp(r.bottom - r.top, 1L, height);
  LONG left = info.rcMonitor.left + (width - x) / 2, top = info.rcMonitor.top + (height - y) / 2;
  r = {left, top, left + x, top + y};
  p.ptMaxPosition = {-1, -1};
  if (p.showCmd != SW_SHOWMAXIMIZED)
    p.showCmd = SW_SHOWNOACTIVATE;
  return p;
}
} // namespace window_placement

// WinEvent callbacks arrive on the installing thread when it pumps its
// queue. Defer placement until the app has had time to restore its bounds.
class Shepherd {
  struct Move {
    DWORD pid;
    WINDOWPLACEMENT after;
  };
  ccd::Transaction &transaction;
  HMONITOR phone{};
  HWINEVENTHOOK hook{};
  static inline thread_local Shepherd *owner = nullptr;
  std::set<HWND> known;
  std::map<HWND, ULONGLONG> pending;
  std::map<HWND, Move> moved;
  ULONGLONG next = 0;

  static BOOL CALLBACK remember(HWND w, LPARAM context) {
    reinterpret_cast<Shepherd *>(context)->known.insert(w);
    return TRUE;
  }
  static void CALLBACK event(HWINEVENTHOOK, DWORD type, HWND w, LONG obj, LONG child, DWORD,
                             DWORD) {
    if (!owner || !w || obj != OBJID_WINDOW || child != CHILDID_SELF)
      return;
    if (type == EVENT_OBJECT_DESTROY) {
      owner->known.erase(w);
      owner->pending.erase(w);
      owner->moved.erase(w);
    } else if (type == EVENT_OBJECT_SHOW && GetAncestor(w, GA_ROOT) == w &&
               owner->known.insert(w).second) {
      owner->pending[w] = GetTickCount64() + 300;
    }
  }
  static DWORD process(HWND w) {
    DWORD pid = 0;
    GetWindowThreadProcessId(w, &pid);
    return pid;
  }
  static bool placement(HWND w, WINDOWPLACEMENT &p) {
    p.length = sizeof(p);
    return GetWindowPlacement(w, &p);
  }
  static bool unchanged(HWND w, const Move &m) {
    WINDOWPLACEMENT p{};
    return process(w) == m.pid && placement(w, p) && window_placement::same(p, m.after);
  }
  static bool place(HWND w, WINDOWPLACEMENT p, HMONITOR screen) {
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (!GetMonitorInfoW(screen, &info))
      return false;
    auto next = window_placement::center(p, info);
    return window_placement::apply(w, next) && MonitorFromWindow(w, MONITOR_DEFAULTTONULL) == screen;
  }
  bool place(HWND w, WINDOWPLACEMENT p) { return place(w, p, phone); }

public:
  static bool eligible(HWND w, bool minimized = false) {
    if (!w || !IsWindowVisible(w) || w == GetShellWindow() || w == GetDesktopWindow() ||
        GetAncestor(w, GA_ROOT) != w || (!minimized && IsIconic(w)) || IsHungAppWindow(w))
      return false;
    auto style = GetWindowLongPtrW(w, GWL_STYLE);
    auto ex = GetWindowLongPtrW(w, GWL_EXSTYLE);
    if ((style & WS_CHILD) || (ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)) ||
        (!(style & WS_CAPTION) && !(ex & WS_EX_APPWINDOW)))
      return false;
    DWORD cloaked = 0;
    if (FAILED(DwmGetWindowAttribute(w, DWMWA_CLOAKED, &cloaked, sizeof(cloaked))) || cloaked)
      return false;
    DWORD pid = process(w);
    if (!pid || pid == GetCurrentProcessId())
      return false;
    HANDLE p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid), token{};
    if (!p)
      return false;
    bool opened = OpenProcessToken(p, TOKEN_QUERY, &token);
    CloseHandle(p);
    if (!opened)
      return false;
    TOKEN_ELEVATION e{};
    DWORD bytes;
    bool allowed =
        GetTokenInformation(token, TokenElevation, &e, sizeof(e), &bytes) && !e.TokenIsElevated;
    CloseHandle(token);
    return allowed;
  }

private:
  void bring(HWND w) {
    if (!eligible(w))
      return;
    auto home = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
    if (!home || home == phone)
      return;
    Move m{process(w), {}};
    WINDOWPLACEMENT before{};
    if (!placement(w, before))
      return;
    transaction.remember(w, ccd::query());
    if (place(w, before) && placement(w, m.after)) {
      moved[w] = m;
      note("Moved window pid=%lu to phone\n", m.pid);
    } else if (process(w) == m.pid) {
      window_placement::apply(w, before);
    }
  }

public:
  Shepherd(HMONITOR target, ccd::Transaction &tx) : transaction(tx), phone(target) {
    ccd::require(EnumWindows(remember, reinterpret_cast<LPARAM>(this)), "Window inventory");
    hook = SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW, nullptr, event, 0, 0,
                           WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    ccd::require(hook != nullptr, "Window hook");
    owner = this;
  }
  // Maximized on that screen (apps.h).
  static bool fill(HWND w, HMONITOR screen) {
    WINDOWPLACEMENT p{};
    if (!eligible(w, true) || !placement(w, p))
      return false;
    p.showCmd = SW_SHOWMAXIMIZED;
    return place(w, p, screen);
  }
  // The same on the viewer's, and it stays filled when that is resized.
  bool fill(HWND w) {
    Move m{process(w), {}};
    transaction.remember(w, ccd::query());
    if (!fill(w, phone) || !placement(w, m.after))
      return false;
    pending.erase(w);
    moved[w] = m;
    return true;
  }
  void active() {
    ccd::attempt([&] { bring(GetForegroundWindow()); });
  }
  void pump() {
    auto now = GetTickCount64();
    if (now < next)
      return;
    next = now + 25;
    MSG msg;
    while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
      TranslateMessage(&msg);
      DispatchMessageW(&msg);
    }
    std::vector<HWND> ready;
    std::erase_if(pending, [&](auto &entry) {
      if (entry.second > now)
        return false;
      ready.push_back(entry.first);
      return true;
    });
    for (auto w : ready)
      ccd::attempt([&] { bring(w); });
  }
  void beforeDisplayChange() {
    std::erase_if(moved, [&](auto &entry) {
      return !unchanged(entry.first, entry.second) ||
             MonitorFromWindow(entry.first, MONITOR_DEFAULTTONULL) != phone;
    });
  }
  void resized(HMONITOR target) {
    phone = target;
    // Foreign window calls can reenter the destroy hook.
    auto previous = std::move(moved);
    for (auto &[w, m] : previous) {
      WINDOWPLACEMENT p{};
      if (process(w) == m.pid && eligible(w) && placement(w, p)) {
        if (MonitorFromWindow(w, MONITOR_DEFAULTTONULL) != phone)
          place(w, p);
        if (process(w) == m.pid && placement(w, m.after))
          moved[w] = m;
      }
    }
  }
  void stop() {
    owner = nullptr;
    UnhookWinEvent(hook);
    hook = nullptr;
  }
  ~Shepherd() {
    if (hook)
      stop();
  }
};
