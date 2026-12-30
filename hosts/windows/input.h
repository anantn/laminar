#pragma once
#include <algorithm>
#include <array>
#include <condition_variable>
#include <cstdio>
#include <mutex>
#include <stdexcept>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>
#include "held.h"
#include "elevated.h"

// Only the paired session pump applies Actions. The watchdog and console
// handler may release input even while WGC or the encoder is blocked.
class DesktopInput {
  static inline std::mutex mutex;
  static inline DesktopInput *active = nullptr;
  HMONITOR monitor;
  RECT bounds{};
  POINT point{};
  InputPolicy policy{};
  Held game; // whether one holds the mouse
  Held::State mouseIs = Held::Shown;
  POINT last{}; // where the viewer last pointed
  bool scrolling = false; // a trackpad or finger, between its begin and end
  bool stopped = false;
  static inline Foreground front;
  static inline std::condition_variable_any connected;
  // The host can owe releases longer than the session lasts.
  static inline std::vector<INPUT> owed;
  bool blocked = false, pressed = false, wake = false; // a move after a touch
  POINT real{}, press{};
  ULONGLONG woke = 0;
  // At most four modifiers, a held drag and one transient button/key.
  std::array<INPUT, MOUSE_BUTTONS + 5> releases{}; // and four modifiers with a key
  UINT held = 0;
  // Physical keys held down (a game's movement keys), apart from the above:
  // they stay down through other input until the viewer lifts them.
  std::array<INPUT, 16> keys{};
  UINT keysHeld = 0;
  // What lets a typed key go again that is down now (Presses in core/live/src/input.rs).
  std::vector<INPUT> tapped;

public:
  // A permission prompt or the lock screen takes input, even key-ups.
  static inline bool (*promptUp)() = nullptr;

private:
#ifdef LAMINAR_INPUT_TEST
  HWND target;
  RECT clip;
  bool inside(POINT p) const {
    RECT current{}, window{};
    POINT cursor{};
    GUITHREADINFO gui{};
    gui.cbSize = sizeof(gui);
    return GetGUIThreadInfo(0, &gui) && gui.hwndFocus == target &&
           GetForegroundWindow() == target && (!gui.hwndCapture || gui.hwndCapture == target) &&
           GetWindowRect(target, &window) && EqualRect(&window, &bounds) &&
           GetClipCursor(&current) && EqualRect(&current, &clip) && GetCursorPos(&cursor) &&
           PtInRect(&clip, cursor) && PtInRect(&clip, p) && WindowFromPoint(cursor) == target &&
           WindowFromPoint(p) == target;
  }
#endif

  static INPUT mouse(DWORD flags, LONG delta = 0) {
    INPUT e{};
    e.type = INPUT_MOUSE;
    e.mi.dwFlags = flags;
    e.mi.mouseData = DWORD(delta);
    return e;
  }
  static INPUT key(WORD vk, WORD unit = 0) {
    INPUT e{};
    e.type = INPUT_KEYBOARD;
    e.ki.wVk = vk;
    e.ki.wScan = vk ? WORD(MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)) : unit; // some games know keys by where they are
    if (!vk)
      e.ki.dwFlags = KEYEVENTF_UNICODE;
    else if ((vk >= VK_PRIOR && vk <= VK_DOWN) || vk == VK_DELETE || vk == VK_LWIN)
      e.ki.dwFlags = KEYEVENTF_EXTENDEDKEY;
    return e;
  }
  static INPUT up(INPUT e) {
    if (e.type == INPUT_KEYBOARD)
      e.ki.dwFlags |= KEYEVENTF_KEYUP;
    else
      e.mi.dwFlags <<= 1; // every up is the bit after its down
    return e;
  }
  // Track only the accepted prefix on a short SendInput. A drag can
  // outlive its modifiers, so key and button releases are independent.
  void record(INPUT e) {
    bool keyboard = e.type == INPUT_KEYBOARD;
    if (keyboard && (e.ki.dwFlags & KEYEVENTF_SCANCODE)) {
      auto same = [&](const INPUT &k) {
        return k.ki.wScan == e.ki.wScan &&
               (k.ki.dwFlags & KEYEVENTF_EXTENDEDKEY) == (e.ki.dwFlags & KEYEVENTF_EXTENDEDKEY);
      };
      auto end = keys.begin() + keysHeld;
      auto found = std::find_if(keys.begin(), end, same);
      if (!(e.ki.dwFlags & KEYEVENTF_KEYUP)) {
        if (found == end && keysHeld < keys.size()) keys[keysHeld++] = up(e);
      } else if (found != end) {
        *found = keys[--keysHeld];
      }
      return;
    }
    constexpr DWORD downs = MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_RIGHTDOWN | MOUSEEVENTF_MIDDLEDOWN |
                            MOUSEEVENTF_XDOWN;
    if (!keyboard && !(e.mi.dwFlags & (downs | downs << 1)))
      return;
    bool down = keyboard ? !(e.ki.dwFlags & KEYEVENTF_KEYUP) : (e.mi.dwFlags & downs);
    if (down) {
      if (held < releases.size()) releases[held++] = up(e);
      return;
    }
    for (UINT i = 0; i < held; ++i) {
      auto &r = releases[i];
      if (r.type == e.type && (keyboard ? r.ki.wVk == e.ki.wVk && r.ki.wScan == e.ki.wScan
                                        : r.mi.dwFlags == e.mi.dwFlags && r.mi.mouseData == e.mi.mouseData)) {
        r = releases[--held];
        return;
      }
    }
  }
  static UINT send(UINT n, INPUT *events, POINT p) {
    (void)p;
    return SendInput(n, events, sizeof(INPUT));
  }
  // Everything held, physical keys too unless `lift` is false.
  void release(bool lift = true) {
    policy = {};
    untap();
    while (lift && keysHeld) {
      if (!send(1, &keys[keysHeld - 1], point)) {
        fprintf(stderr, "SendInput release blocked (UAC or elevated window?)\n");
        break;
      }
      --keysHeld;
    }
    while (held) {
#ifdef LAMINAR_INPUT_TEST
      if (!inside(point))
        return;
#endif
      if (!send(1, &releases[held - 1], point)) {
        fprintf(stderr, "SendInput release blocked (UAC or elevated window?)\n");
        return;
      }
      --held;
    }
  }
  bool untap() {
    if (!tapped.empty()) tapped.erase(tapped.begin(), tapped.begin() + send(UINT(tapped.size()), tapped.data(), point));
    return tapped.empty();
  }
  // A letter, digit or space as the key that types it here, so that a game knows it. As text
  // only (0) if that takes Shift, or if the key would make something else of it: with an input
  // method, Caps Lock or a held key.
  WORD letter(WORD c) const {
    if (keysHeld || c >= 128 || !(isalnum(c) || c == ' ')) return 0;
    for (int k : {VK_LWIN, VK_RWIN, VK_MENU, VK_CONTROL, VK_SHIFT})
      if (GetAsyncKeyState(k) & 0x8000) return 0;
    auto layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), nullptr));
    auto language = PRIMARYLANGID(LOWORD(layout));
    if (language == LANG_CHINESE || language == LANG_JAPANESE || language == LANG_KOREAN || language == LANG_VIETNAMESE) return 0;
    if (GetKeyState(VK_CAPITAL) & 1) return 0;
    auto k = VkKeyScanExW(c, layout);
    return k & 0xFF00 ? 0 : k;
  }
  // Steps without an edge can leave this monitor where nothing confines the cursor. A click
  // there would take the game out of front.
  void stay(POINT at) const {
    if (!PtInRect(&bounds, at)) SetCursorPos(std::clamp(at.x, bounds.left, bounds.right - 1), std::clamp(at.y, bounds.top, bounds.bottom - 1));
  }
  static LONG coordinate(LONG old, LONG origin, LONG end, int value, bool absolute) {
    return absolute ? origin + LONG((int64_t(value) * (end - origin - 1) + 32767) / 65535)
                    : std::clamp(old + value, origin, end - 1);
  }
  // Aim at pixel centres on the entire virtual desktop. Both rectangles
  // are physical pixels under per-monitor V2, even on mixed-DPI monitors.
  static LONG normalized(LONG p, int origin, int length) {
    if (length <= 0 || length > 65536 || p < origin || p - origin >= length)
      throw std::runtime_error("Invalid virtual desktop");
    return LONG(((p - origin) * 65536LL + 32768) / length);
  }
  INPUT move(POINT p) {
    INPUT e = mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
    e.mi.dx =
        normalized(p.x, GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN));
    e.mi.dy =
        normalized(p.y, GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
    return e;
  }
  // Keep the actual ups, independent of anything the viewer releases
  // during a prompt or while a higher-integrity window is in front.
  void pause(bool high) {
    if (high && blocked) return;
    if (high) {
      real = point;
      GetCursorPos(&real);
      game = {};
      mouseIs = Held::Shown;
    } else pressed = wake = false;
    blocked = high;
    policy = {};
    scrolling = false;
    owed.insert(owed.end(), tapped.begin(), tapped.end());
    tapped.clear();
    while (keysHeld) owed.push_back(keys[--keysHeld]);
    while (held) owed.push_back(releases[--held]);
  }
  // Called under mutex, before input and by the watchdog even after disconnect.
  static bool ready() {
    if (!active && owed.empty()) return true;
    bool prompt = promptUp && promptUp();
    bool high = !prompt && front.blocked();
    if (prompt || high) {
      if (active) active->pause(high);
      return false;
    }
    if (active) active->pressed = active->blocked = false;
    if (!owed.empty()) {
      owed.erase(owed.begin(), owed.begin() + send(UINT(owed.size()), owed.data(), {}));
      if (!owed.empty()) return false;
    }
    // Touch may hide the pointer. Wait for activation before moving it.
    if (active && std::exchange(active->wake, false)) {
      auto there = active->move(active->point);
      send(1, &there, active->point);
      active->woke = GetTickCount64();
    }
    return true;
  }
  void place(POINT p) {
    point = p;
    if (pressed && (std::abs(p.x - press.x) > 4 || std::abs(p.y - press.y) > 4))
      pressed = false;
  }
public:
#ifdef LAMINAR_INPUT_TEST
  explicit DesktopInput(HMONITOR m, HWND window, RECT rect)
      : monitor(m), target(window), clip(rect)
#else
  explicit DesktopInput(HMONITOR m)
      : monitor(m)
#endif
  {
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (!GetMonitorInfoW(m, &info))
      throw std::runtime_error("Input monitor");
    bounds = info.rcMonitor;
    if (!GetCursorPos(&point) || !PtInRect(&bounds, point))
      point = {(bounds.left + bounds.right) / 2, (bounds.top + bounds.bottom) / 2};
    static std::jthread watchdog([](std::stop_token stop) {
      while (!stop.stop_requested()) {
        Sleep(50);
        std::unique_lock guard(mutex);
        if (!connected.wait(guard, stop, [] { return active || !owed.empty(); })) break;
        if (!ready() || !active) continue;
        if (live_drag_expired(&active->policy, GetTickCount64() / 1000.0) || (!active->policy.buttons && active->held))
          active->release(false);
      }
    });
    std::lock_guard guard(mutex);
    active = this;
    connected.notify_one();
    fprintf(stderr, "Controlling client connected\n");
  }
  static bool adminFront() {
    std::lock_guard guard(mutex);
    return front.blocked();
  }
  static void shutdown() {
    std::lock_guard guard(mutex);
    if (active) active->stopped = true;
    if (ready() && active) active->release();
  }
  ~DesktopInput() {
    std::lock_guard guard(mutex);
    if (ready()) release();
    pause(false); // what didn't go out is owed
    active = nullptr;
    fprintf(stderr, "Controlling client disconnected\n");
  }
  // Keep the relative origin in sync with the OS position shown to the
  // viewer. The host only samples after its injection grace period. Never
  // rebase an in-flight drag on a delayed or application-warped cursor.
  bool observe(POINT actual) {
    std::lock_guard guard(mutex);
    if (blocked) {
      if (actual.x == real.x && actual.y == real.y) return false;
      real = actual;
    }
    if (held || !PtInRect(&bounds, actual)) return false;
    place(actual);
    return true;
  }
  // What the cursor shows now, asked before `observe`. While a game holds the mouse, steps
  // go in as they are, without an edge, and clicks don't move it.
  Held::State look(bool showing, bool settled, POINT at, bool *local = nullptr, bool suppressed = false) {
    std::lock_guard guard(mutex);
    bool available = ready();
    // After touch Windows reports CURSOR_SUPPRESSED, then zero flags
    // for up to half a second. Keep the tap visible during that gap.
    auto ms = GetTickCount64();
    if (local) *local = blocked || (available && suppressed && woke && ms - woke < 1000 && PtInRect(&bounds, at));
    if (!available || (local && *local)) return Held::Shown;
    // Steps can push the cursor off this monitor, where another program shows it. It comes
    // back at once: the game in front still has the mouse.
    if (mouseIs == Held::Holds && !PtInRect(&bounds, at)) showing = false;
    if (MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) != monitor) showing = true; // not our game
    Held::Look l{showing, settled, at.x, at.y, point.x, point.y};
    l.ms = ms;
    if (!showing) {
      auto front = GetForegroundWindow();
      RECT clip{}, window{};
      const int x = GetSystemMetrics(SM_XVIRTUALSCREEN), y = GetSystemMetrics(SM_YVIRTUALSCREEN);
      const RECT all{x, y, x + GetSystemMetrics(SM_CXVIRTUALSCREEN), y + GetSystemMetrics(SM_CYVIRTUALSCREEN)};
      l.front = front;
      l.confined = GetClipCursor(&clip) && !EqualRect(&clip, &all);
      l.covers = front && front != GetShellWindow() && GetWindowRect(front, &window) && window.left <= bounds.left &&
                 window.top <= bounds.top && window.right >= bounds.right && window.bottom >= bounds.bottom;
    }
    auto now = game.look(l);
    if (now != mouseIs) note("cursor %s%s\n", now == Held::Holds ? "held: " : now ? "hidden" : "shown", now == Held::Holds ? game.why : "");
    if (now == Held::Holds) stay(at);
    // The next step goes on from where the game's menu shows it.
    else if (mouseIs == Held::Holds && !held && PtInRect(&bounds, at)) point = at;
    return mouseIs = now;
  }
  bool dragging() {
    std::lock_guard guard(mutex);
    return policy.buttons != 0;
  }
  void report(Live *live) {
    std::lock_guard guard(mutex);
    live_pointer(live, float(point.x - bounds.left) / (bounds.right - bounds.left - 1),
                 float(point.y - bounds.top) / (bounds.bottom - bounds.top - 1));
  }
  bool apply(Action a) {
    std::lock_guard guard(mutex);
    if (stopped) return false;
    if (!ready() && !blocked) return false;
    if (held && !policy.buttons) return false;
    if (a.kind == TYPED) return !blocked && untap();
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (!GetMonitorInfoW(monitor, &info) || !EqualRect(&bounds, &info.rcMonitor))
      throw std::runtime_error("Input monitor changed");
    if (blocked && a.kind != 1 && a.kind != 8) {
#ifdef LAMINAR_INPUT_TEST
      if (!inside(point)) return false;
#endif
      if (a.key || (a.kind != 2 && a.kind != 6 && a.kind != 7)) return false;
      if (a.kind == 6) {
        press = point;
        pressed = true;
        return false;
      }
      if (!std::exchange(pressed, false) && a.kind == 7) return false;
      if (!front.tap(point)) return false;
      wake = true;
      ready();
      return true;
    }
    // While a game holds the mouse, `point` is an old place and a click is a shot.
    if ((a.kind == 2 || a.kind == 5 || a.kind == 6) && mouseIs != Held::Holds && !held && front.raise(point)) return false;
    if ((a.kind == 4 || a.kind == 9) && !untap()) return false;
    POINT p = point;
    InputPolicy next = policy;
    Injection result{};
    if (!live_translate(&next, a, GetTickCount64() / 1000.0, &result)) {
      policy = next;
      return false;
    }
    WORD mods = result.modifiers;
    std::vector<INPUT> body;
    auto tap = [&](INPUT e) {
      body.push_back(e);
      body.push_back(up(e));
    };
    constexpr DWORD buttons[] = {MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_RIGHTDOWN,
                                 MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XDOWN};
    static_assert(std::size(buttons) == MOUSE_BUTTONS);
    auto button = [&] { return mouse(buttons[a.key], a.key > 2 ? a.key - 2 : 0); }; // XBUTTON1 and 2
    const bool holds = mouseIs == Held::Holds;
    POINT step{};
    switch (a.kind) {
    case 1:
      if (holds) step = {a.x, a.y};
      else p = {coordinate(p.x, bounds.left, bounds.right, a.x, false), coordinate(p.y, bounds.top, bounds.bottom, a.y, false)};
      break;
    case 8: {
      // A viewer that doesn't lock the mouse. A game that reads offsets gets its way as steps.
      const POINT to{coordinate(0, bounds.left, bounds.right, a.x, true), coordinate(0, bounds.top, bounds.bottom, a.y, true)};
      if (holds && game.back) step = {to.x - last.x, to.y - last.y};
      else p = to;
      last = to;
      break;
    }
    case 2:
    case 5:
      // Windows derives double clicks from successive down/up pairs.
      tap(a.kind == 2 ? button() : mouse(MOUSEEVENTF_RIGHTDOWN));
      break;
    case 6:
    case 7:
      body.push_back(a.kind == 7 ? up(button()) : button());
      break;
    case 3: {
      // 40 points per detent. Keep fractional detents from both touch
      // and momentum. Windows horizontal wheel is positive to the right.
      // A mouse on a Mac has no begin and few points: a detent for each step.
      bool step = a.phase == 2 && !scrolling;
      scrolling = a.phase == 1 || (scrolling && a.phase != 4);
      auto turn = [&](int points) {
        int delta = points * (WHEEL_DELTA / 40);
        return !step ? delta : delta > 0 ? std::max(delta, WHEEL_DELTA) : std::min(delta, -WHEEL_DELTA);
      };
      if (a.y)
        body.push_back(mouse(MOUSEEVENTF_WHEEL, turn(a.y)));
      if (a.x)
        body.push_back(mouse(MOUSEEVENTF_HWHEEL, turn(-a.x)));
      if (body.empty())
        return false;
      break;
    }
    case 11:
    case 12: {
      // Physical keys: where the key is, so the host's own layout decides
      // what it types. Modifiers arrive as keys of their own.
      if (!result.win_scan) return false;
      INPUT e{};
      e.type = INPUT_KEYBOARD;
      e.ki.wScan = WORD(result.win_scan & 0xFF);
      e.ki.dwFlags = KEYEVENTF_SCANCODE | ((result.win_scan & 0xE000) ? KEYEVENTF_EXTENDEDKEY : 0) |
                     (a.kind == 12 ? KEYEVENTF_KEYUP : 0);
      body.push_back(e);
      mods = 0;
      break;
    }
    case 9:
    case 4:
      if (result.length) {
        if (WORD vk = result.length == 1 ? letter(result.first) : 0) body.push_back(key(vk));
        else tap(key(0, result.first));
        if (result.length == 2) tap(key(0, result.second));
      } else {
        body.push_back(key(result.win_key));
      }
      break;
    default:
      return false;
    }
#ifdef LAMINAR_INPUT_TEST
    if (!inside(p)) {
      fprintf(stderr, "Refused outside test window\n");
      return false;
    }
#endif
    if (blocked) {
      place(p);
      return true;
    }
    if (policy.buttons && a.kind == 1 && !a.x && !a.y) {
      policy = next;
      return true;
    }
    if (POINT at; holds && (a.kind == 2 || a.kind == 5 || a.kind == 6) && GetCursorPos(&at)) stay(at);
    std::vector<INPUT> batch;
    constexpr WORD keys[] = {VK_LWIN, VK_MENU, VK_CONTROL, VK_SHIFT};
    for (unsigned i = 0; i < 4; ++i)
      if ((mods & (1 << i)) && !(GetAsyncKeyState(keys[i]) & 0x8000))
        batch.push_back(key(keys[i]));
    auto modifiers = batch.size();
    // A fast swipe can deliver down, one move and up in one pump.
    // Preserve the held move in the destination queue. Sending another
    // move on release can replace it before the app sees MK_LBUTTON.
    if (a.kind != 4 && a.kind != 9 && a.kind != 7 && a.kind != 11 && a.kind != 12) {
      const bool steps = holds && (a.kind != 8 || game.back);
      auto motion = steps ? mouse(MOUSEEVENTF_MOVE) : move(p);
      if (steps) motion.mi.dx = step.x, motion.mi.dy = step.y;
      if (policy.buttons)
        motion.mi.dwFlags |= MOUSEEVENTF_MOVE_NOCOALESCE;
      if (!steps || step.x || step.y) batch.push_back(motion);
      if (a.kind == 1 || a.kind == 8) game.stepped(steps ? step.x : p.x - point.x, steps ? step.y : p.y - point.y);
    }
    batch.insert(batch.end(), body.begin(), body.end());
    while (modifiers)
      batch.push_back(up(batch[--modifiers]));
    if (batch.empty()) return policy = next, true;
    auto n = send(UINT(batch.size()), batch.data(), p);
    for (UINT i = 0; i < n; ++i)
      record(batch[i]);
    if (n != batch.size()) {
      fprintf(stderr, "SendInput incomplete. Windows blocks elevated windows and UAC.\n");
      if (ready()) release();
      return false;
    }
    // A typed key stays down until TYPED, its modifiers don't.
    if ((a.kind == 4 || a.kind == 9) && body[0].ki.wVk) record(tapped.emplace_back(up(body[0])));
    policy = next;
    point = p;
    return true;
  }
};
