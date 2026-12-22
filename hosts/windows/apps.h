// One program for a viewer who picked it under "Start in": its front window
// comes forward and fills the viewer's screen, maximized as a person would do
// it. The journal (placement.h) has its place from before the session.
#pragma once
#include "shepherd.h"
#include <atomic>
#include <condition_variable>
#include <map>
#include <mutex>
#include <string>

namespace apps {
struct Filled {
  HWND w{};
  DWORD pid{};
  WINDOWPLACEMENT before{};
  HMONITOR screen{};
};
// Only core's one thread for opened programs uses it.
inline Filled filled;

// The session's thread owns the viewer's screen and the journal, so it places
// the window. No session: nobody takes the request, and `ask` gives up.
struct Request {
  std::mutex m;
  std::condition_variable answered;
  HWND w{};
  bool ok{}, done{};
};
inline Request request;
inline bool ask(HWND w) {
  std::unique_lock l(request.m);
  request.w = w;
  request.ok = request.done = false;
  bool answered = request.answered.wait_for(l, std::chrono::seconds(5), [] { return request.done; });
  request.w = nullptr;
  return answered && request.ok;
}
inline void pump(Shepherd *shepherd, HMONITOR screen) {
  std::unique_lock l(request.m, std::try_to_lock);
  if (!l || !request.w || request.done)
    return;
  ccd::attempt([&] { request.ok = shepherd ? shepherd->fill(request.w) : Shepherd::fill(request.w, screen); });
  request.done = true;
  request.answered.notify_one();
}

inline std::wstring file(HWND w) {
  DWORD pid = 0;
  GetWindowThreadProcessId(w, &pid);
  auto process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (!process)
    return {};
  std::wstring path(32768, 0);
  DWORD size = DWORD(path.size());
  path.resize(QueryFullProcessImageNameW(process, 0, path.data(), &size) ? size : 0);
  CloseHandle(process);
  return path;
}
inline std::string utf8(const std::wstring &s) {
  std::string out(size_t(WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), nullptr, 0, nullptr, nullptr)), 0);
  WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), out.data(), int(out.size()), nullptr, nullptr);
  return out;
}
inline std::wstring wide(const char *s) {
  int n = MultiByteToWideChar(CP_UTF8, 0, s, -1, nullptr, 0);
  std::wstring out(size_t(std::max(n, 1)), 0);
  MultiByteToWideChar(CP_UTF8, 0, s, -1, out.data(), n);
  out.resize(out.size() - 1);
  return out;
}
// As Task Manager shows it: "Google Chrome", not "chrome".
inline std::wstring title(const std::wstring &path) {
  auto name = path.substr(path.rfind(L'\\') + 1);
  name = name.substr(0, name.rfind(L'.'));
  std::vector<char> info(GetFileVersionInfoSizeW(path.c_str(), nullptr));
  struct { WORD language, codepage; } *t{};
  wchar_t *text{};
  UINT size = 0;
  if (info.empty() || !GetFileVersionInfoW(path.c_str(), 0, DWORD(info.size()), info.data()) ||
      !VerQueryValueW(info.data(), L"\\VarFileInfo\\Translation", reinterpret_cast<void **>(&t), &size) ||
      size < sizeof *t)
    return name;
  wchar_t key[64];
  swprintf(key, 64, L"\\StringFileInfo\\%04x%04x\\FileDescription", t->language, t->codepage);
  if (VerQueryValueW(info.data(), key, reinterpret_cast<void **>(&text), &size) && size > 1 && *text)
    return std::wstring(text, wcsnlen(text, size));
  return name;
}

// The front one first, those in the taskbar last, as EnumWindows has them.
inline std::vector<std::pair<HWND, std::wstring>> windows() {
  std::vector<std::pair<HWND, std::wstring>> all;
  EnumWindows([](HWND w, LPARAM out) -> BOOL {
    // A dialog belongs to another window, which is the one to fill.
    if (Shepherd::eligible(w, true) && !GetWindow(w, GW_OWNER))
      if (auto path = file(w); !path.empty())
        reinterpret_cast<decltype(all) *>(out)->emplace_back(w, std::move(path));
    return TRUE;
  }, reinterpret_cast<LPARAM>(&all));
  return all;
}
inline size_t list(char *out, size_t size) {
  auto start = std::chrono::steady_clock::now();
  static std::mutex m;
  static std::map<std::wstring, std::string> names; // reading one opens its file
  std::lock_guard l(m);
  std::wstring own(32768, 0);
  own.resize(GetModuleFileNameW(nullptr, own.data(), DWORD(own.size())));
  own.resize(own.rfind(L'\\') + 1); // the viewer lies beside the host
  std::string text;
  for (auto &[w, path] : windows()) {
    // One process shows every Store app's window, so its path names none.
    if (!_wcsnicmp(path.c_str(), own.c_str(), own.size()) || path.ends_with(L"\\ApplicationFrameHost.exe"))
      continue;
    auto [name, fresh] = names.try_emplace(path);
    if (fresh)
      name->second = utf8(title(path));
    auto line = utf8(path) + "\t" + name->second + "\n";
    if (text.size() + line.size() <= size && text.find(line) == text.npos)
      text += line;
  }
  note("Programs listed in %lld us\n", (long long)std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - start).count());
  memcpy(out, text.data(), text.size());
  return text.size();
}

// Windows lets only the program with the last input change the window in front.
inline void front(HWND w) {
  INPUT nothing{};
  nothing.type = INPUT_MOUSE;
  nothing.mi.dwFlags = MOUSEEVENTF_MOVE;
  SendInput(1, &nothing, sizeof nothing);
  SetForegroundWindow(w);
}
inline void back() {
  auto f = std::exchange(filled, {});
  DWORD pid = 0;
  WINDOWPLACEMENT now{};
  GetWindowThreadProcessId(f.w, &pid);
  // The journal may have been first, or the person changed it.
  if (!f.w || pid != f.pid || IsHungAppWindow(f.w) || !window_placement::placement(f.w, now) ||
      now.showCmd != SW_SHOWMAXIMIZED || window_placement::same(now, f.before))
    return;
  window_placement::apply(f.w, f.before);
}
inline bool show(const char *utf, uint32_t wait) {
  auto path = wide(utf);
  auto until = GetTickCount64() + wait;
  auto find = [&] {
    HWND first = nullptr;
    for (auto &[w, file] : windows())
      if (!_wcsicmp(file.c_str(), path.c_str()) && (!first || (IsIconic(first) && !IsIconic(w))))
        first = w;
    return first;
  };
  auto found = find();
  while (!found && GetTickCount64() < until) {
    Sleep(100);
    // One that has just opened gets a moment to find its own place, and a
    // splash screen to go.
    if (find()) {
      Sleep(500);
      found = find();
    }
  }
  if (!found)
    return false;
  Filled f{found, 0, {}, {}};
  GetWindowThreadProcessId(found, &f.pid);
  if (!f.pid || !window_placement::placement(found, f.before))
    return false;
  // Chosen again after a lost link, and still as we left it: its own place is
  // the one from then.
  if (filled.w == f.w && filled.pid == f.pid && f.before.showCmd == SW_SHOWMAXIMIZED &&
      filled.screen == MonitorFromWindow(found, MONITOR_DEFAULTTONULL))
    f.before = filled.before;
  else
    back();
  if (!ask(found))
    return false;
  f.screen = MonitorFromWindow(found, MONITOR_DEFAULTTONULL);
  filled = f;
  front(found);
  return true;
}
// A maximized window follows its screen's size by itself.
inline bool again(const char *, uint32_t) { return true; }
} // namespace apps
