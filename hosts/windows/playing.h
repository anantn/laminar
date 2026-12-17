// Whether a game may be reading a controller. Windows doesn't say who does, so
// a full screen program, anything from a Steam library and any program with a
// library for controllers loaded count as one. Not Explorer, which always has
// one, nor a browser, which keeps it after one page asked for controllers.
#pragma once
#include <windows.h>

#include <algorithm>
#include <atomic>
#include <psapi.h>
#include <shellapi.h>
#include <string>
#include <thread>

// These take a path in lower case.
inline bool gameFile(const std::wstring &path) {
  return path.find(L"\\steamapps\\common\\") != path.npos;
}

inline bool desktopProgram(const std::wstring &path) {
  for (auto name : {L"explorer", L"chrome", L"msedge", L"firefox", L"brave", L"opera", L"vivaldi"})
    if (path.ends_with(std::wstring(L"\\") + name + L".exe")) return true;
  return false;
}

inline bool readsControllers(HANDLE process) {
  HMODULE all[2048];
  DWORD size = 0;
  if (!K32EnumProcessModulesEx(process, all, sizeof all, &size, LIST_MODULES_ALL)) return true;
  for (DWORD i = 0; i < std::min(size, DWORD(sizeof all)) / sizeof *all; ++i) {
    wchar_t name[32]; // a longer one is cut
    if (!K32GetModuleBaseNameW(process, all[i], name, 32)) continue;
    for (auto library : {L"xinput", L"dinput", L"gameinput"})
      if (!_wcsnicmp(name, library, wcslen(library))) return true;
  }
  return false;
}

// A window without a title bar over its whole screen, and not the desktop. The shell tells the same
// (SHQueryUserNotificationState), but answers only when it has caught up with the displays:
// up to 6.7 s after a change of size (24 Dec 2026). This asks no other program.
inline bool fullScreen() {
  auto w = GetForegroundWindow();
  RECT r{};
  MONITORINFO m{sizeof m, {}, {}, 0};
  wchar_t name[16] = {};
  return w && w != GetDesktopWindow() && w != GetShellWindow() && (!GetClassNameW(w, name, 16) || wcscmp(name, L"WorkerW")) &&
         (GetWindowLongPtrW(w, GWL_STYLE) & WS_CAPTION) != WS_CAPTION && GetWindowRect(w, &r) &&
         GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &m) && r.left <= m.rcMonitor.left &&
         r.top <= m.rcMonitor.top && r.right >= m.rcMonitor.right && r.bottom >= m.rcMonitor.bottom;
}

inline bool look() {
  QUERY_USER_NOTIFICATION_STATE state;
  if (FAILED(SHQueryUserNotificationState(&state)) || state == QUNS_BUSY || state == QUNS_RUNNING_D3D_FULL_SCREEN ||
      state == QUNS_PRESENTATION_MODE)
    return true;
  DWORD id = 0;
  GetWindowThreadProcessId(GetForegroundWindow(), &id);
  if (!id) return false; // an empty desktop
  auto process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, id);
  if (!process) return true;
  std::wstring path(32768, 0);
  DWORD size = DWORD(path.size());
  bool on = true;
  if (QueryFullProcessImageNameW(process, 0, path.data(), &size)) {
    path.resize(CharLowerBuffW(path.data(), size));
    on = gameFile(path) || (!desktopProgram(path) && readsControllers(process));
  }
  CloseHandle(process);
  return on;
}

// Asked all through a session. A look takes 2 to 150 ms, so another thread
// looks, and rests 20 times as long as that took.
inline bool playing() {
  static std::atomic<bool> on{true};
  static auto ask = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  static ULONGLONG at = (std::thread([] {
                           while (WaitForSingleObject(ask, INFINITE) == WAIT_OBJECT_0) {
                             auto from = GetTickCount64();
                             on = look();
                             Sleep(DWORD(200 + 20 * (GetTickCount64() - from)));
                           }
                         }).detach(),
                         0);
  auto now = GetTickCount64();
  if (now - at > 5000) on = true; // another session
  if (now - at >= 100) at = now, SetEvent(ask);
  return on;
}
