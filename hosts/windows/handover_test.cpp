// The displays through changes of size, without a viewer: handover_test OUT.txt [SESSIONS]
// Interactive test for a PC nobody uses, with laminar-guard.exe beside it. Writes each change
// of the active displays with its time, and at the end whether all is as before.
// --die MS stops in a session (0) or MS after it. --recover runs the next host's startup.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <future>
#include <map>
#include <memory>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#include "Live.h"
// Windows' refusal while it still arranges a display (31), made here: of the calls that put one
// display alone, how many in a row are refused. The host's own code has no switch for it.
static struct Refusals {
  int each = 0;          // this many before every one that passes
  int onward = -1;       // from this one on, all
  int asked = 0, refused = 0;
  bool now() {
    const int n = asked++;
    const bool no = (onward >= 0 && n >= onward) || (each && n % (each + 1) < each);
    refused += no;
    return no;
  }
} refusals;
static LONG WINAPI askWindows(UINT n, DISPLAYCONFIG_PATH_INFO *p, UINT m, DISPLAYCONFIG_MODE_INFO *d, UINT flags) {
  return n == 1 && (flags & SDC_APPLY) && refusals.now() ? 31 : SetDisplayConfig(n, p, m, d, flags);
}
#define SetDisplayConfig askWindows
#include "transaction.h"
#include "locked.h"
#include "asking.h"
#include "playing.h"

static FILE *out;
// The only two calls into Laminar's library that the displays need.
extern "C" uint64_t live_clock(void) { return uint64_t(std::chrono::steady_clock::now().time_since_epoch().count()); }
static unsigned long long clock0() {
  FILETIME t;
  GetSystemTimeAsFileTime(&t);
  return ((unsigned long long)t.dwHighDateTime << 32 | t.dwLowDateTime) / 10000 - 11644473600000ull;
}
static std::wstring displays() {
  std::wstring all;
  for (DWORD i = 0;; ++i) {
    DISPLAY_DEVICEW d{};
    d.cb = sizeof d;
    DEVMODEW m{};
    m.dmSize = sizeof m;
    if (!EnumDisplayDevicesW(nullptr, i, &d, 0)) break;
    if (!(d.StateFlags & DISPLAY_DEVICE_ACTIVE) || !EnumDisplaySettingsW(d.DeviceName, ENUM_CURRENT_SETTINGS, &m)) continue;
    wchar_t line[160];
    swprintf(line, 160, L" [%ls %lux%lu@%lu at %ld,%ld%ls]", d.DeviceName + 4, m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency,
             m.dmPosition.x, m.dmPosition.y, d.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE ? L" main" : L"");
    all += line;
  }
  return all;
}
static std::wstring windows() {
  std::vector<std::wstring> all;
  EnumWindows([](HWND w, LPARAM a) -> BOOL {
    DWORD cloaked = 0;
    DwmGetWindowAttribute(w, DWMWA_CLOAKED, &cloaked, sizeof cloaked);
    RECT r{};
    if (!IsWindowVisible(w) || cloaked || !GetWindowRect(w, &r) || IsRectEmpty(&r)) return TRUE;
    wchar_t c[64]{}, line[160];
    GetClassNameW(w, c, 64);
    if (!wcscmp(c, L"ConsoleWindowClass")) return TRUE; // this test's own
    swprintf(line, 160, L" [%ls %ld,%ld %ldx%ld]", c, r.left, r.top, r.right - r.left, r.bottom - r.top);
    reinterpret_cast<std::vector<std::wstring> *>(a)->push_back(line);
    return TRUE;
  }, reinterpret_cast<LPARAM>(&all));
  std::sort(all.begin(), all.end()); // not by who lies in front
  std::wstring text;
  for (auto &l : all) text += l;
  return text;
}
static void say(const char *what, const std::wstring &more = L"") {
  fprintf(out, "%llu %s%ls\n", clock0(), what, more.c_str());
  fflush(out);
}
static void die() {
  say("terminating", displays());
  TerminateProcess(GetCurrentProcess(), 0);
  throw std::runtime_error("TerminateProcess failed");
}
int main(int n, char **v) {
  if (n < 2 || !(out = fopen(v[1], "w"))) return 2;
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  if (n == 3 && !strcmp(v[2], "--recover")) {
    bool ok = ccd::attempt([] {
      ccd::recover();
      auto worker = desktop_icons::watch(ccd::Journal::location());
      if (worker.joinable()) worker.join();
    });
    bool left = GetFileAttributesW(desktop_icons::location().c_str()) != INVALID_FILE_ATTRIBUTES;
    say(left ? "icon note left" : "no icon note left", displays());
    return ok && !left ? 0 : 1;
  }
  if (n > 2 && !strcmp(v[2], "--die")) {
    if (n != 4 || !*v[3] || strspn(v[3], "0123456789") != strlen(v[3])) return 2;
    auto ms = strtoul(v[3], nullptr, 10);
    if (ms == INFINITE) return 2;
    ccd::attempt([&] {
      say("before", displays());
      {
        ccd::Transaction t;
        GUID id;
        ccd::require(SUCCEEDED(CoCreateGuid(&id)), "GUID");
        t.attach(id, 1280, 762, 120, true, true);
        say("attached", displays());
        Sleep(ms ? 1500 : 750);
        if (!ms) die();
        ccd::require(t.finish(), "Restore failed");
      }
      auto worker = desktop_icons::watch(ccd::Journal::location());
      if (worker.joinable()) worker.detach();
      Sleep(ms);
      die();
    });
    return 1;
  }
  const auto was = displays(), stood = windows();
  const auto icons = desktop_icons::read();
  std::vector<std::thread> settling;
  say("before", was);
  say("the shell's windows before:", stood);
  std::atomic<bool> stop = false;
  std::thread watch([&] {
    for (std::wstring last = was; !stop; Sleep(20))
      if (auto now = displays(); now != last) say("  now", last = now);
  });
  // What a session's start may ask, asked all the time: who is held up by a change, and how long.
  std::vector<std::thread> asks;
  auto keepAsking = [&](const char *what, auto ask) {
    asks.emplace_back([&, what, ask]() mutable {
      for (; !stop; Sleep(50)) {
        const auto began = GetTickCount64();
        ask();
        if (const auto took = GetTickCount64() - began; took > 100)
          say(("    " + std::string(what) + " answered after " + std::to_string(took) + " ms").c_str());
      }
    });
  };
  keepAsking("the shell (full screen?)", [last = std::wstring()]() mutable {
    QUERY_USER_NOTIFICATION_STATE s{};
    const auto began = GetTickCount64();
    const auto w = GetForegroundWindow();
    const bool ours = fullScreen();
    SHQueryUserNotificationState(&s);
    if (GetTickCount64() - began > 100 || w != GetForegroundWindow()) return; // not of one moment
    wchar_t c[64]{}, line[200];
    RECT r{};
    GetClassNameW(w, c, 64), GetWindowRect(w, &r);
    swprintf(line, 200, L"we say %ls, the shell %d%ls [%ls %ld,%ld %ldx%ld style %lx]", ours ? L"full" : L"no", int(s),
             ours == (s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_BUSY) ? L"" : L" DIFFERENT", c, r.left, r.top, r.right - r.left,
             r.bottom - r.top, GetWindowLongW(w, GWL_STYLE));
    if (last != line) say("    full screen: ", last = line);
  });
  keepAsking("our own look for a full screen", [] { fullScreen(); });
  keepAsking("the permission prompt's desktop", [] { askingNow(); });
  std::map<std::array<UINT, 3>, GUID> ids;
  int wrong = 0;
  struct Step { UINT w, h; DWORD rest; UINT hz = 120; int allOn = 0; }; // 2: and the session is still there to see it
  const Step a{1280, 762, 3000}, b{1000, 700, 3000}, c{1440, 900, 3000};
  // The number of calls that put a display alone: one at a session's start and at each change,
  // one more where Windows answers a display's removal: at a third size, or from there back to the first.
  const struct { const char *what; Refusals no; std::vector<Step> steps; bool ends, beside = false; } plan[] = {
      {"two sizes, then off", {}, {{1280, 762, 700}, {1440, 900, 300}}, false},
      {"one size for 1.5 s", {}, {{1280, 762, 1500}}, false},
      {"back to the second size", {}, {{1440, 900, 700}}, false},
      {"changes seconds apart", {}, {a, b, a, b, a}, false},
      {"three sizes in turn", {}, {a, b, c, a, b}, false},
      {"three sizes within a second each", {}, {{1280, 762, 700}, {1000, 700, 700}, c}, false},
      {"two within 1.5 s, as the Mac app dials", {}, {{1280, 768, 1400}, a}, false},
      {"each call refused three times", {3}, {a, b, a, c}, false},
      {"another rate, as with a game in front", {}, {{1280, 762, 3000, 240}, {1280, 762, 3000, 60}, {1280, 762, 3000, 240}, {1000, 700, 3000, 60}, {1280, 762, 3000, 240}}, false},
      {"Windows turns all displays on in between", {}, {{1280, 762, 3000, 120, 1}, {1000, 700, 3000, 120, 1}, {1280, 762, 3000, 120, 1}, {1440, 900, 3000, 120, 1}}, false},
      {"the same, seen by the session", {}, {{1280, 762, 3000, 120, 2}, {1000, 700, 3000, 120, 2}, {1280, 762, 3000, 120, 2}}, false},
      {"and each call refused three times", {3}, {{1280, 762, 3000, 120, 2}, {1000, 700, 3000, 120, 2}}, false},
      {"Extended display, beside the monitors", {}, {a, b, a}, false, true},
      {"refused for good at a change", {0, 1}, {a, b}, true},
      {"refused for good on the way back", {0, 2}, {a, b, a}, true},
  };
  for (auto &session : plan) {
    if (n > 2 && &session - plan >= atoi(v[2])) break;
    say("a session: ", std::wstring(session.what, session.what + strlen(session.what)));
    refusals = session.no;
    bool stopped = false, ended = false;
    try {
      ccd::Transaction t;
      try {
        for (auto &s : session.steps) {
          // A size has the same display each time, as in the host (live_display_id).
          GUID &id = ids[{s.w, s.h, s.hz}];
          if (IsEqualGUID(id, GUID{})) ccd::require(SUCCEEDED(CoCreateGuid(&id)), "GUID");
          const auto began = GetTickCount64();
          (void)std::async(std::launch::async, [&] { return t.attach(id, s.w, s.h, s.hz, true, !session.beside); }).get();
          say(("asked for " + std::to_string(s.w) + "x" + std::to_string(s.h) + ", given after " + std::to_string(GetTickCount64() - began) + " ms:").c_str(), displays());
          Sleep(s.rest);
          const auto at = displays();
          const bool alone = at.find(L"[", at.find(L"[") + 1) == std::wstring::npos;
          const auto all = std::count(at.begin(), at.end(), L'[') == std::count(was.begin(), was.end(), L'[') + 1;
          const bool right = session.beside ? all && at.find(std::to_wstring(s.w) + L"x" + std::to_wstring(s.h) + L"@120 at 0,0 main") != std::wstring::npos : alone;
          if (s.rest > 2000 && !right) ++wrong;
          say(right ? "later: right" : "later: NOT AS ASKED", at);
          if (s.allOn) { // as after a monitor was plugged in or woke
            const auto rc = SetDisplayConfig(0, nullptr, 0, nullptr, SDC_APPLY | SDC_TOPOLOGY_EXTEND);
            Sleep(1500);
            say(("all displays turned on, " + std::to_string(rc) + ":").c_str(), displays());
            if (s.allOn == 2) {
              const auto began = GetTickCount64();
              while (displays() != at && GetTickCount64() - began < 8000) t.stayAlone(), Sleep(5);
              const bool back = displays() == at;
              wrong += !back;
              say(back ? ("alone again after " + std::to_string(GetTickCount64() - began) + " ms").c_str() : "NOT ALONE AGAIN", displays());
            }
          }
        }
      } catch (const std::exception &e) {
        stopped = true, say((std::string("the change failed: ") + e.what()).c_str());
      }
      ended = t.finish();
    } catch (const std::exception &e) {
      say((std::string("STOPPED: ") + e.what()).c_str());
    }
    if (ended)
      settling.push_back(desktop_icons::watch(ccd::Journal::location()));
    if (session.steps.back().rest >= 3000) Sleep(3000);
    const bool back = displays() == was;
    if (stopped != session.ends || !ended || !back) ++wrong;
    say(("the session ended, " + std::to_string(refusals.refused) + " of " + std::to_string(refusals.asked) + " calls refused, monitors " + (ended && back ? "as before" : "NOT AS BEFORE")).c_str(), displays());
    if (!ended) break; // nothing more on a PC that isn't as it was
  }
  Sleep(1500);
  stop = true, watch.join();
  for (auto &t : asks) t.join();
  for (auto &t : settling)
    if (t.joinable()) t.join();
  const auto is = displays();
  auto stand = windows();
  // The shell tidies its taskbars seconds later (one twice at a place, gone after 4 s, 24 Dec 2026).
  // Explorer had missed the last changes 10 s after them (25 Dec 2026): a minute, and we say how long.
  const auto tidy = GetTickCount64();
  while (stand != stood && GetTickCount64() - tidy < 60000) Sleep(500), stand = windows();
  if (GetTickCount64() - tidy > 1000) say(("the shell's windows after " + std::to_string((GetTickCount64() - tidy) / 1000) + " s more:").c_str(), stand);
  if (is != was) ++wrong;
  say(is == was ? "monitors as before" : "MONITORS DIFFER", is);
  wrong += stand != stood;
  say(stand == stood ? "windows as before" : "windows differ, before:", stand == stood ? L"" : stood + L"\n  after:" + stand);
  const auto now = desktop_icons::read();
  bool same = !icons.empty() && icons.size() == now.size();
  for (auto &icon : icons) {
    if (std::none_of(now.begin(), now.end(), [&](auto &other) {
          return *icon.name && !wcscmp(icon.name, other.name) && !desktop_icons::apart(icon.at, other.at);
        })) {
      say("icon moved or missing: ", icon.name);
      same = false;
    }
  }
  wrong += !same;
  say(same ? "icons as before" : "ICONS DIFFER");
  say(wrong ? "FAILED" : "PASSED");
  return wrong ? 1 : 0;
}
