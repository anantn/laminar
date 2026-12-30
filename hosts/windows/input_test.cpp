// Cross-build with the same LLVM-MinGW as the host. This test runs in a
// non-interactive SSH session. No window, desktop access or real input.
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <windows.h>
#include <algorithm>
#include <atomic>
#include <cassert>
#include <cstdio>
#include <stdexcept>
#include <thread>
#include <vector>
#include "Live.h"
#include "tail.h"

static std::vector<INPUT> events;
static UINT limit = UINT_MAX;
static ULONGLONG rightUp;
static UINT recordInputs(UINT count, INPUT *batch, int) {
  auto n = std::min(count, limit);
  limit = UINT_MAX;
  events.insert(events.end(), batch, batch + n);
  for (UINT i = 0; i < n; ++i)
    if (batch[i].type == INPUT_MOUSE && batch[i].mi.dwFlags == MOUSEEVENTF_RIGHTUP)
      rightUp = GetTickCount64();
  return n;
}
static RECT screen{-1920, -1080, 0, 0};
static int metric(int id) {
  switch (id) {
  case SM_XVIRTUALSCREEN:
    return -1920;
  case SM_YVIRTUALSCREEN:
    return -1080;
  case SM_CXVIRTUALSCREEN:
    return 7280;
  case SM_CYVIRTUALSCREEN:
    return 2520;
  default:
    abort();
  }
}
#define SendInput recordInputs
#define GetMonitorInfoW(m, i) ((void)(m), (i)->rcMonitor = screen, TRUE)
static POINT cursorAt{-1920, -1080};
static BOOL knows = FALSE;
#define GetCursorPos(p) (*(p) = cursorAt, knows)
#define GetAsyncKeyState(k) ((void)(k), 0)
#define GetSystemMetrics metric
static std::atomic<uint64_t> now = 0; // or the real time
static RECT clipped{-1920, -1080, 5360, 1440}, gameWindow{-1920, -1080, 0, 0};
static POINT put{1, 1};
#define GetClipCursor(r) (*(r) = clipped, TRUE)
// The host and ordinary window have the same level. The child under
// the point is ordinary even when its root is elevated.
static std::atomic<DWORD> foreground = 1;
static std::atomic<bool> prompt = false;
static DWORD rootAt = 1;
static int queries, touches;
static bool touchAvailable = true, touchActivates = true;
static POINT touched;
static DWORD owner(HWND w, DWORD *id) {
  if (!id) return 0;
  *id = DWORD(uintptr_t(w));
  return w != nullptr;
}
static BOOL token(HANDLE h, void *data) {
  ++queries;
  if (h == HANDLE(3) || h == HANDLE(4)) return FALSE; // 4 also refuses our messages
  static SID sid{};
  sid.SubAuthorityCount = 1;
  sid.SubAuthority[0] = h == HANDLE(2) ? 501 : 500;
  static_cast<TOKEN_MANDATORY_LABEL *>(data)->Label.Sid = &sid;
  return TRUE;
}
static BOOL WINAPI touch(HSYNTHETICPOINTERDEVICE, const POINTER_TYPE_INFO *t, UINT32 n) {
  auto &p = t->touchInfo.pointerInfo;
  assert(n == 1 && t->type == PT_TOUCH && p.pointerType == PT_TOUCH);
  assert(p.pointerFlags & (touches % 2 ? POINTER_FLAG_UP : POINTER_FLAG_DOWN));
  ++touches;
  touched = p.ptPixelLocation;
  if (touchActivates && p.pointerFlags & POINTER_FLAG_UP) foreground = 1;
  return TRUE;
}
static void *proc(const char *name) {
  if (!touchAvailable) return nullptr;
  if (!strcmp(name, "InjectSyntheticPointerInput")) return reinterpret_cast<void *>(touch);
  if (!strcmp(name, "DestroySyntheticPointerDevice")) return reinterpret_cast<void *>(+[](HSYNTHETICPOINTERDEVICE) {});
  return reinterpret_cast<void *>(+[](POINTER_INPUT_TYPE, ULONG, POINTER_FEEDBACK_MODE) { return HSYNTHETICPOINTERDEVICE(1); });
}
#define GetProcAddress(m, name) ((void)(m), proc(name))
#define GetForegroundWindow() HWND(uintptr_t(foreground.load()))
static LONG_PTR style = 0;
#define GetWindowLongPtrW(w, which) ((void)(w), style)
#define SetForegroundWindow(w) (foreground = DWORD(uintptr_t(w)), TRUE)
#define GetWindowThreadProcessId owner
#define WindowFromPoint(p) ((void)(p), HWND(1))
#define GetAncestor(w, which) ((void)(w), HWND(uintptr_t(rootAt)))
#define OpenProcess(access, inherit, id) HANDLE(uintptr_t(id))
#define OpenProcessToken(h, access, t) (*(t) = (h), TRUE)
#define GetTokenInformation(h, kind, data, size, bytes) ((void)(bytes), ::token(h, data))
#define CloseHandle(h) ((void)(h))
static BOOL post(HWND w, UINT message) {
  assert(message >= 0xC000);
  SetLastError(w == HWND(4) ? ERROR_ACCESS_DENIED : ERROR_INVALID_WINDOW_HANDLE);
  return w != HWND(4) && w != HWND(5);
}
#define PostMessageW(w, m, a, b) post(w, m)
#define QueryFullProcessImageNameA(h, flags, path, n) ((void)(n), FALSE)
static HMONITOR gameMonitor = nullptr;
#define MonitorFromWindow(w, how) ((void)(w), gameMonitor)
#define GetShellWindow() ((HWND)2)
#define GetWindowRect(w, r) ((void)(w), *(r) = gameWindow, TRUE)
#define SetCursorPos(x, y) (put = {x, y}, TRUE)
#define GetTickCount64() (::now ? ::now.load() : (GetTickCount64)())
#include "input.h"

int main() {
  CaptureTail tail;
  for (int k : {1, 8}) tail.input(k, 0);
  assert(!tail.verify(1000000000));
  tail.input(7, 0);
  tail.captured(16000000);
  assert(!tail.verify(49000000) && tail.verify(50000000));
  assert(!tail.verify(1000000000));
  tail.input(2, 1000000000);
  tail.captured(1040000000);
  assert(!tail.verify(1100000000));
  for (int i = 0; i < 5; ++i)
    tail.input(8, 1200000000 + i * 10000000, true);
  assert(tail.verify(1250000000));
  tail.input(1, 1300000000);
  assert(!tail.verify(1800000000));
  fprintf(stderr, "Passed single quiet-tail probe, full-frame cancellation and idle suppression\n");
  for (bool fail : {false, true}) {
    try {
      DesktopInput session(nullptr);
      assert(session.apply({6, 0, 0, 0, 0, 0, 0, 0}));
      if (fail)
        throw std::runtime_error("capture");
    } catch (const std::runtime_error &) {
      assert(fail);
    }
    assert(events.back().mi.dwFlags == MOUSEEVENTF_LEFTUP);
  }
  // Read the recorded events after the watchdog is done with this session.
  events.clear();
  ULONGLONG start, last;
  {
    DesktopInput stationary(nullptr);
    start = GetTickCount64();
    assert(stationary.apply({6, 0, 0, 0, 0, 1, 0, 0}));
    assert(stationary.apply({1, 20, 10, 0, 0, 0, 0, 0}));
    for (int i = 0; i < 10; ++i) {
      Sleep(500);
      assert(stationary.apply({1, 0, 0, 0, 0, 0, 0, 0}));
    }
    last = GetTickCount64();
    Sleep(2400);
  }
  assert(events.size() == 4 && events[1].mi.dwFlags == MOUSEEVENTF_RIGHTDOWN &&
         events[3].mi.dwFlags == MOUSEEVENTF_RIGHTUP);
  assert(rightUp >= last + 1980 && rightUp <= last + 2250);
  fprintf(stderr, "Passed stationary right drag, pause %llu ms, timeout %llu ms\n", last - start,
          rightUp - last);
  // The end of a session lets go of all that is left.
  {
    DesktopInput left(nullptr);
    for (WORD key : {0, 3, 4}) assert(left.apply({6, 0, 0, 0, 0, key, 0, 0}));
    events.clear();
  }
  assert(events.size() == 3 && events[2].mi.dwFlags == MOUSEEVENTF_LEFTUP);
  for (int i : {0, 1})
    assert(events[i].mi.dwFlags == MOUSEEVENTF_XUP && events[i].mi.mouseData == (i ? XBUTTON1 : XBUTTON2));
  // An older Windows keeps its ordinary input path.
  touchAvailable = false;
  foreground = 2;
  assert(!Foreground{}.blocked());
  foreground = 1;
  touchAvailable = true;
  DesktopInput::promptUp = [] { return prompt.load(); };
  // The session ends before the administrator window goes away.
  {
    DesktopInput previous(nullptr);
    assert(previous.apply({11, 0, 0, 0, 0, 225, 0, 0}));
    assert(previous.apply({6, 0, 0, 0, 0, 0, 0, 0}));
    events.clear();
    foreground = 2;
    assert(!previous.apply({12, 0, 0, 0, 0, 225, 0, 0}));
  }
  assert(events.empty());
  foreground = 1;
  DesktopInput::shutdown();
  assert(events.size() == 2 && events[0].ki.wScan == 0x2A && events[0].ki.dwFlags & KEYEVENTF_KEYUP &&
         events[1].mi.dwFlags == MOUSEEVENTF_LEFTUP);
  DesktopInput d(nullptr);
  auto send = [&](int kind, int x = 0, int y = 0, WORD key = 0, WORD flags = 0) {
    events.clear();
    bool done = d.apply({kind, x, y, kind == 3 ? 2 : 0, 0, key, flags, 0});
    if (done && (kind == 4 || kind == 9)) d.apply({TYPED, 0, 0, 0, 0, 0, 0, 0});
    return done;
  };
  auto position = [](LONG x, LONG y) {
    auto m = events.front().mi;
    assert((m.dwFlags & MOUSEEVENTF_VIRTUALDESK) && (m.dwFlags & MOUSEEVENTF_ABSOLUTE));
    assert(m.dx * 7280 / 65536 - 1920 == x && m.dy * 2520 / 65536 - 1080 == y);
  };
  {
    assert(send(11, 0, 0, 225) && send(6));
    now = 5000;
    foreground = 2;
    bool local = false;
    assert(d.look(false, true, cursorAt, &local) == Held::Shown && local);
    int before = queries;
    assert(!send(7) && !send(12, 0, 0, 225) && !send(11, 0, 0, 4));
    assert(!send(4, 0, 0, 'w') && !send(TYPED) && !send(3, 0, 30) && !send(5));
    assert(!send(6, 0, 0, 1) && !send(7, 0, 0, 1) && !send(2, 0, 0, 2));
    assert(send(8, 65535, 0) && events.empty() && !d.observe(cursorAt));
    assert(!send(6) && send(1, -40) && send(1, 40) && !send(7));
    assert(queries == before && !touches && !d.dragging());
    assert(d.observe({-900, -700}) && send(1, 9) && !d.observe({-900, -700}));
    foreground = 0;
    assert(!send(6));
    now += 45;
    rootAt = 2;
    assert(!send(7) && !touches && events.empty() && !d.dragging());
    foreground = 2;
    rootAt = 1;
    assert(!send(6) && send(1, 2) && send(7) && !d.dragging());
    assert(touches == 2 && touched.x == 1920 - 889 && touched.y == 1080 - 700);
    assert(events.size() == 3 && events[0].ki.dwFlags & KEYEVENTF_KEYUP &&
           events[1].mi.dwFlags == MOUSEEVENTF_LEFTUP && events[2].mi.dwFlags & MOUSEEVENTF_MOVE);
    assert(!send(7) && events.empty());
    assert(d.look(true, true, {-889, -700}, &local, true) == Held::Shown && local);
    now += 1100;
    assert(d.look(true, true, {-889, -700}, &local, true) == Held::Shown && !local);
    // The tap brings nothing forward, and somebody closes the window later.
    touchActivates = false;
    foreground = 2;
    assert(send(2) && touches == 4 && send(1, 30) && events.empty());
    foreground = 1;
    d.look(true, true, {-889, -700}, &local, true);
    assert(events.size() == 1);
    position(-859, -700);
    touchActivates = true;
    assert(d.apply({9, 0, 0, 0, 0, 124, 0, 0}));
    prompt = true;
    foreground = 2;
    assert(!send(1, 10) && !send(2) && touches == 4);
    prompt = false;
    assert(send(2) && touches == 6 && !d.dragging());
    assert(events.size() == 2 && events[0].ki.wVk == VK_RIGHT && events[0].ki.dwFlags & KEYEVENTF_KEYUP);
    assert(send(11, 0, 0, 4));
    prompt = true;
    assert(!send(12, 0, 0, 4));
    foreground = 3; // unreadable
    prompt = false;
    assert(d.apply({1, 1, 0, 0, 0, 0, 0, 0}));
    assert(events.size() == 2 && events[0].ki.dwFlags & KEYEVENTF_KEYUP);
    // An administrator of another account, or the system.
    foreground = 4;
    assert(DesktopInput::adminFront() && !send(4, 0, 0, 'w') && events.empty());
    rootAt = 4;
    int taps = touches;
    assert(!send(2) && touches == taps);
    rootAt = 1;
    assert(send(2) && touches == taps + 2 && !DesktopInput::adminFront());
    // A press on an administrator window behind the one in front brings it forward.
    foreground = 1;
    for (int kind : {6, 2, 5}) for (DWORD behind : {2, 4}) {
      rootAt = behind;
      assert(!send(kind) && foreground == behind && events.size() == 1 && events[0].mi.dwFlags == MOUSEEVENTF_MOVE);
      assert(!send(7) && events.empty() && !d.dragging());
      foreground = rootAt = 1;
      assert(send(1, 1));
    }
    assert(send(6) && d.dragging() && events.size() >= 1);
    rootAt = 2; // a drag that began in front goes on over it
    assert(send(7) && foreground == 1);
    style = WS_EX_NOACTIVATE; // an overlay
    assert(send(2) && foreground == 1);
    style = 0;
    rootAt = 1;
    now = 0;
    fprintf(stderr, "Passed elevated foreground, prompt priority, held releases, local pointer and taps\n");
  }
  assert(d.observe({-1200, -620}));
  assert(send(1, 1, -2));
  position(-1199, -622);
  assert(send(6));
  assert(d.dragging() && !d.observe({-100, -100}));
  assert(send(1, 400, 0));
  position(-799, -622);
  assert(events.size() == 1 && events[0].mi.dwFlags & MOUSEEVENTF_MOVE_NOCOALESCE);
  assert(send(7));
  assert(events.size() == 1 && events[0].mi.dwFlags == MOUSEEVENTF_LEFTUP);
  fprintf(stderr, "Passed OS rebase, held single-move drag and release without warp\n");
  assert(send(8, 65535, 65535));
  position(-1, -1);
  assert(send(1, -16384, -16384));
  position(-1920, -1080);
  assert(send(1, 80, 95));
  position(-1840, -985);
  {
    // A game holds the mouse: ten screens to the right arrive whole, and the cursor stays out of it.
    now = 1000;
    LONG sum = 0;
    auto turn = [&](int kind, int count) {
      for (int i = 0; i < count; ++i) {
        assert(send(kind, 8, -1) && events.size() == 1);
        if (events[0].mi.dwFlags == MOUSEEVENTF_MOVE) sum += events[0].mi.dx;
        if (i % 4 == 3) now += 33, d.look(false, false, {-1, -500});
      }
    };
    assert(d.look(true, true, {-900, -500}) == Held::Shown && d.observe({-900, -500}));
    assert(d.look(false, true, {-900, -500}) == Held::Hidden);
    turn(1, 60);
    assert(d.look(false, false, {-1, -500}) == Held::Holds);
    sum = 0, turn(1, 2400);
    assert(sum == 19200);
    assert(send(2) && events.size() == 2 && events[0].mi.dwFlags == MOUSEEVENTF_LEFTDOWN); // a shot, no move
    rootAt = 2; // an administrator window where the pointer was before the game
    assert(send(2) && events.size() == 2 && events[0].mi.dwFlags == MOUSEEVENTF_LEFTDOWN && foreground == 1);
    rootAt = 1;
    assert(send(6, 0, 0, 1) && send(1, 7, 7) && (events[0].mi.dwFlags & MOUSEEVENTF_ABSOLUTE) == 0 && send(7, 0, 0, 1));
    assert(send(8, 65535, 65535)); // a finger still points
    position(-1, -1);
    // Nothing keeps it here: back to the nearest point when it left the monitor, also before a click.
    assert(d.look(false, true, {300, -300}) == Held::Holds && put.x == -1 && put.y == -300);
    // Out there another program shows it. That isn't this game letting go.
    put = {};
    assert(d.look(true, false, {300, -300}) == Held::Holds && put.x == -1 && put.y == -300);
    knows = TRUE, cursorAt = {5000, 20};
    assert(send(1, 8, 0) && put.y == -300 && send(6) && put.x == -1 && put.y == -1 && send(7));
    knows = FALSE;
    // A game on another monitor isn't this viewer's.
    gameMonitor = (HMONITOR)1;
    assert(d.look(false, true, {-900, -500}) == Held::Shown);
    gameMonitor = nullptr;
    // The game's menu: places again, from where the cursor is, also with the mouse still moving.
    assert(d.look(false, true, {-900, -500}) == Held::Hidden);
    turn(1, 60);
    assert(d.look(false, false, {-1, -500}) == Held::Holds && d.look(true, false, {-700, -400}) == Held::Shown);
    assert(send(1, 5, 5));
    position(-695, -395);
    // One that puts the cursor back gets the way of a viewer that only sends places.
    for (int i = 0; i < 3; ++i) assert(send(1, 9, 0) && d.look(false, true, {-900, -500}) != Held::Shown);
    assert(send(8, 0, 0) && send(8, 65535, 0) && events[0].mi.dwFlags == MOUSEEVENTF_MOVE && events[0].mi.dx == 1919);
    assert(d.look(true, true, {-1840, -985}) == Held::Shown && d.observe({-1840, -985}));
    now = 0;
    fprintf(stderr, "Passed a game that holds the mouse\n");
  }
  assert(send(2) && events[2].mi.dwFlags == MOUSEEVENTF_LEFTUP);
  assert(send(5) && events[2].mi.dwFlags == MOUSEEVENTF_RIGHTUP);
  assert(send(2, 0, 0, 2) && events[2].mi.dwFlags == MOUSEEVENTF_MIDDLEUP);
  for (WORD button : {1, 2}) {
    assert(send(6, 0, 0, button));
    assert(!send(7));
    assert(send(1) && events.empty());
    assert(send(7, 0, 0, button));
    assert(events.back().mi.dwFlags == (button == 1 ? MOUSEEVENTF_RIGHTUP : MOUSEEVENTF_MIDDLEUP));
  }
  // Aim with the right button and fire with the left, with the side buttons down.
  assert(send(6, 0, 0, 1) && send(6, 0, 0, 3) && send(6, 0, 0, 4));
  assert(events.back().mi.dwFlags == MOUSEEVENTF_XDOWN && events.back().mi.mouseData == XBUTTON2);
  for (int i = 0; i < 3; ++i) {
    assert(send(6) && events.back().mi.dwFlags == MOUSEEVENTF_LEFTDOWN);
    assert(!send(6) && send(1, 5, 0));
    assert(send(7) && events.back().mi.dwFlags == MOUSEEVENTF_LEFTUP && d.dragging());
  }
  assert(send(7, 0, 0, 1) && events.back().mi.dwFlags == MOUSEEVENTF_RIGHTUP);
  assert(send(7, 0, 0, 3) && events.back().mi.dwFlags == MOUSEEVENTF_XUP && events.back().mi.mouseData == XBUTTON1);
  assert(send(7, 0, 0, 4) && !d.dragging());
  for (auto [code, vk] : {std::pair{55, VK_LWIN},
                          {115, VK_HOME},
                          {116, VK_PRIOR},
                          {117, VK_DELETE},
                          {119, VK_END},
                          {121, VK_NEXT}}) {
    assert(send(9, 0, 0, code) && events[0].ki.wVk == vk);
    assert(events[1].ki.dwFlags == (KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP));
  }
  // A step of a plain mouse on a Mac, then the same points from a trackpad.
  assert(send(3, -10, -20) && LONG(events[1].mi.mouseData) == -120);
  assert(events[2].mi.dwFlags == MOUSEEVENTF_HWHEEL && events[2].mi.mouseData == 120);
  assert(send(3, 0, 60) && events[1].mi.mouseData == 180);
  assert(!d.apply({3, 0, 0, 1, 0, 0, 0, 0}));
  assert(send(3, -10, -20) && LONG(events[1].mi.mouseData) == -60 && events[2].mi.mouseData == 30);
  assert(!d.apply({3, 0, 0, 4, 0, 0, 0, 0}));
  assert(send(3, 0, -1) && LONG(events[1].mi.mouseData) == -120);
  assert(send(9, 0, 0, 122) && events[0].ki.wVk == VK_F1);
  assert(send(9, 0, 0, 124) && events[0].ki.wVk == VK_RIGHT);
  assert(events[1].ki.dwFlags == (KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP));
  assert(send(4, 0, 0, 8) && events[0].ki.wVk == VK_BACK);
  assert(!send(4, 0, 0, 0xd83d, 8));
  assert(send(4, 0, 0, 0xde03) && events.size() == 6);
  assert(events[0].ki.wVk == VK_SHIFT && events[1].ki.wScan == 0xd83d &&
         events[3].ki.wScan == 0xde03);
  // A phone's letter is the key that types it, and stays down until TYPED.
  for (int kind : {4, 9}) {
    events.clear();
    assert(d.apply({kind, 0, 0, 0, 0, WORD(kind == 4 ? 'w' : 124), 0, 0}) && events.size() == 1);
    auto down = events[0].ki;
    assert(down.wVk == (kind == 4 ? 'W' : VK_RIGHT) && down.wScan == (kind == 4 ? 0x11 : 0x4D) && !(down.dwFlags & KEYEVENTF_KEYUP));
    assert(send(1, 1, 1)); // the pointer still moves
    assert(send(TYPED) && events.size() == 1 && events[0].ki.wVk == down.wVk && (events[0].ki.dwFlags & KEYEVENTF_KEYUP));
    assert(send(TYPED) && events.empty());
  }
  // The monitor changes while a letter is down: it still goes up, and the next is refused.
  {
    events.clear();
    assert(d.apply({4, 0, 0, 0, 0, 'w', 0, 0}) && events.size() == 1);
    auto was = screen;
    screen.right += 640;
    assert(send(TYPED) && events.size() == 1 && events[0].ki.wVk == 'W' && (events[0].ki.dwFlags & KEYEVENTF_KEYUP));
    bool refused = false;
    try { d.apply({4, 0, 0, 0, 0, 'w', 0, 0}); } catch (const std::runtime_error &) { refused = true; }
    assert(refused);
    screen = was;
    assert(send(4, 0, 0, 'd') && events[0].ki.wVk == 'D');
    fprintf(stderr, "Passed a letter let go after the monitor changed\n");
  }
  assert(send(4, 0, 0, 'W') && events[0].ki.dwFlags == KEYEVENTF_UNICODE); // Shift: as text
  assert(send(4, 0, 0, 0xe9) && events[0].ki.dwFlags == KEYEVENTF_UNICODE && events[0].ki.wScan == 0xe9);
  assert(send(4, 0, 0, '?', 4) && events[2].ki.wVk == VK_OEM_2);
  // Physical keys: a scan code, so the host's own layout picks the character.
  // No pointer move, no added modifiers, and a held key survives other input.
  assert(send(11, 0, 0, 4) && events.size() == 1 && events[0].ki.wScan == 0x1E &&
         events[0].ki.dwFlags == KEYEVENTF_SCANCODE);
  assert(send(11, 0, 0, 225) && events[0].ki.wScan == 0x2A);
  assert(send(11, 0, 0, 80) &&
         events[0].ki.dwFlags == (KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY) &&
         events[0].ki.wScan == 0x4B);
  assert(send(1, 1, 1) && events.size() == 1 && events[0].type == INPUT_MOUSE);
  events.clear();
  Sleep(200); // the watchdog leaves held physical keys alone
  assert(events.empty());
  for (WORD usage : {80, 225, 4}) {
    assert(send(12, 0, 0, usage) && events.size() == 1 &&
           (events[0].ki.dwFlags & KEYEVENTF_KEYUP));
  }
  assert(!send(11, 0, 0, 72));
  fprintf(stderr, "Passed physical keys as scan codes\n");
  assert(send(6));
  assert(!send(6) && !send(2));
  limit = 5;
  assert(!send(4, 0, 0, 'a', 15));
  // A partial send through key-down must release the key, all four
  // modifiers and the earlier held mouse button.
  assert(events.size() == 11);
  assert(events[5].ki.wVk == 'A' && events[5].ki.dwFlags == KEYEVENTF_KEYUP);
  assert(events.back().mi.dwFlags == MOUSEEVENTF_LEFTUP);
  assert(!send(7));
  assert(send(6));
  assert(send(11, 0, 0, 7));
  DesktopInput::shutdown();
  assert(events.back().mi.dwFlags == MOUSEEVENTF_LEFTUP);
  assert(events[events.size() - 2].ki.wScan == 0x20 &&
         (events[events.size() - 2].ki.dwFlags & KEYEVENTF_KEYUP));
  assert(!send(1));
  fprintf(stderr, "Passed negative-origin geometry, clicks, wheels, key mapping, partial writes, "
                  "teardown and shutdown\n");
}
