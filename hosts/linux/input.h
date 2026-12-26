#include "place.h"
#include <X11/extensions/XTest.h>
#include <X11/keysym.h>
#include <chrono>
#include <utility>

// X scrolls in clicks. As on Windows one is 40 points, and what is left over
// waits for more until the wheel turns back.
struct Wheel {
  int x, y;
  bool gesture; // a trackpad's or a finger's, between its begin and end
  int turn(int &part, int points, Action a) {
    // A mouse on a Mac has no begin and few points: a click for each step.
    if (points && !gesture && a.phase == 2) return points > 0 ? std::max(1, points / 40) : std::min(-1, points / 40);
    if (part * points < 0) part = 0;
    part += points;
    int clicks = part / 40;
    part %= 40;
    return clicks;
  }
};

// Private Xvfb default US layout. Shortcuts use the core's HID usages.
struct Input {
  Display *d;
  InputPolicy policy{};
  std::array<bool, 256> held{};
  unsigned w = 1, h = 1; // current screen; Display's copy goes stale after RandR
  bool locked = false;    // another client holds pointer lock
  bool stepped = false;   // the last movement was a captured step
  XPoint last{-1, -1}, placed{-1, -1};
  Wheel wheel{};
  std::chrono::steady_clock::time_point warped{};
  bool warping(std::chrono::steady_clock::time_point now) const { return now - warped < std::chrono::milliseconds(500); }
  // Characters the layout lacks, as dictation may type, go on keys without a
  // meaning, in turn: an app may look one up well after the key was pressed.
  std::vector<std::pair<KeyCode, KeySym>> spare{};
  size_t turn = 0;
  bool looked = false;
  KeyCode borrow(unsigned unicode) {
    KeySym sym = unicode < 256 ? unicode : 0x1000000 | unicode;
    if (!std::exchange(looked, true)) {
      int low, high, each;
      XDisplayKeycodes(d, &low, &high);
      auto map = XGetKeyboardMapping(d, KeyCode(low), high - low + 1, &each);
      for (int code = high; map && code >= low && spare.size() < 16; --code)
        if (std::all_of(map + (code - low) * each, map + (code - low + 1) * each, [](KeySym s) { return s == NoSymbol; }))
          spare.push_back({KeyCode(code), NoSymbol});
      if (map) XFree(map);
    }
    for (auto [code, has] : spare)
      if (has == sym) return code;
    if (spare.empty()) return 0;
    auto &[code, has] = spare[turn++ % spare.size()];
    KeySym both[] = {has = sym, sym};
    XChangeKeyboardMapping(d, code, 2, both, 1);
    XSync(d, False);
    return code;
  }
  // A viewer that sends a key as one tap. A game that looks once per picture
  // at which keys are down would miss one that is up again at once. TYPED ends
  // it; this is for when none comes.
  static constexpr double TAP = .1;
  std::vector<KeyCode> tapped{}; // down now, released in reverse
  std::vector<KeyCode> lifted{}; // the person's Shift, up for this tap only
  double tappedAt = 0;
  void untap() {
    for (; !tapped.empty(); tapped.pop_back()) XTestFakeKeyEvent(d, tapped.back(), False, 0);
    for (; !lifted.empty(); lifted.pop_back()) XTestFakeKeyEvent(d, lifted.back(), True, 0);
  }
  // X counts the wheel as buttons 4 to 7.
  static unsigned button(unsigned n) { return std::array{1, 3, 2, 8, 9}[n]; }
  void release(double now) {
    if (!tapped.empty() && now - tappedAt >= TAP) untap(), XFlush(d);
    auto held = policy.buttons;
    if (live_drag_expired(&policy, now)) {
      for (unsigned n = 0; n < MOUSE_BUTTONS; ++n)
        if (held >> n & 1) XTestFakeButtonEvent(d, button(n), False, 0);
      XFlush(d);
    }
  }
  // A host that died mid-press leaves XTest keys and buttons down; start clean.
  void clear() {
    char keys[32];
    XQueryKeymap(d, keys);
    for (unsigned code = 8; code < 256; ++code)
      if (keys[code / 8] & (1 << code % 8)) XTestFakeKeyEvent(d, code, False, 0);
    Window root, child;
    int x, y, wx, wy;
    unsigned mask = 0;
    XQueryPointer(d, DefaultRootWindow(d), &root, &child, &x, &y, &wx, &wy, &mask);
    for (unsigned b = 1; b <= 3; ++b)
      if (mask & (Button1Mask << (b - 1))) XTestFakeButtonEvent(d, b, False, 0);
    for (unsigned b : {8, 9}) XTestFakeButtonEvent(d, b, False, 0); // the mask leaves these out
    XFlush(d);
  }
  ~Input() {
    release(1e30);
    KeySym none = NoSymbol;
    for (auto [code, has] : spare)
      if (has) XChangeKeyboardMapping(d, code, 1, &none, 1);
    for (unsigned code = 0; code < held.size(); ++code)
      if (held[code]) XTestFakeKeyEvent(d, code, False, 0);
    XFlush(d);
  }
  static KeySym symbol(Injection e) {
    auto k = e.hid;
    if (!k) return e.length == 1 && e.first >= 32 && e.first <= 126 ? e.first : NoSymbol;
    if (k >= 4 && k <= 29) return XK_a + k - 4;
    if (k >= 30 && k <= 39) return "1234567890"[k - 30];
    if (k >= 40 && k <= 43) return std::array{XK_Return, XK_Escape, XK_BackSpace, XK_Tab}[k - 40];
    if (k == 50) return XK_backslash;
    if (k == 57) return XK_Caps_Lock;
    if (k >= 44 && k <= 56) return " -=[]\\\0;'\x60,./"[k - 44];
    if (k >= 58 && k <= 69) return XK_F1 + k - 58;
    if (k >= 74 && k <= 82)
      return std::array{XK_Home,  XK_Page_Up, XK_Delete, XK_End, XK_Page_Down,
                        XK_Right, XK_Left,    XK_Down,   XK_Up}[k - 74];
    if (k >= 70 && k <= 73)
      return std::array{XK_Print, XK_Scroll_Lock, XK_Pause, XK_Insert}[k - 70];
    if (k >= 83 && k <= 100)
      return std::array{XK_Num_Lock, XK_KP_Divide, XK_KP_Multiply, XK_KP_Subtract, XK_KP_Add,
                        XK_KP_Enter, XK_KP_1, XK_KP_2, XK_KP_3, XK_KP_4, XK_KP_5, XK_KP_6,
                        XK_KP_7, XK_KP_8, XK_KP_9, XK_KP_0, XK_KP_Decimal, XK_less}[k - 83];
    if (k == 103) return XK_KP_Equal;
    if (k >= 104 && k <= 111) return XK_F13 + k - 104;
    if (k >= 224 && k <= 231)
      return std::array{XK_Control_L, XK_Shift_L, XK_Alt_L, XK_Super_L,
                        XK_Control_R, XK_Shift_R, XK_Alt_R, XK_Super_R}[k - 224];
    return NoSymbol;
  }
  XPoint inside(int x, int y) const {
    return {short(std::clamp(x, place.x, place.x + int(w) - 1)), short(std::clamp(y, place.y, place.y + int(h) - 1))};
  }
  // An app put the pointer elsewhere on this monitor. On another one it is there for the
  // viewer's window that shows that one (--beside), or for the person at the computer.
  bool moved(int x, int y) const {
    auto in = inside(x, y);
    return placed.x >= 0 && (x != placed.x || y != placed.y) && in.x == x && in.y == y;
  }
  // The X server doesn't let a mouse leave its monitors for the display that a viewer has
  // beside them. Putting it there works, and from then on it moves freely.
  void enter(int &x, int &y) {
    auto in = inside(x, y);
    if (!place.part || (in.x == x && in.y == y)) return;
    XWarpPointer(d, None, DefaultRootWindow(d), 0, 0, 0, 0, x = in.x, y = in.y);
    placed = in;
  }
  bool inject(Action a) {
    if (a.kind == TYPED) return untap(), XFlush(d), true;
    Injection e{};
    InputPolicy next = policy;
    if (!live_translate(&next, a, live_clock() * 1e-9, &e)) {
      policy = next;
      return false;
    }
    if (a.kind != 1 && a.kind != 8) untap(); // whatever comes next comes after it
    auto click = [&](unsigned n) {
      XTestFakeButtonEvent(d, n, True, 0);
      XTestFakeButtonEvent(d, n, False, 0);
    };
    switch (a.kind) {
    case 1: {
      // Captured viewer: relative steps. An app that re-centres the cursor between
      // them holds pointer lock, the same signal as for absolute motion below.
      bool past = false;
      Window root, child;
      int px, py, wx, wy;
      unsigned mask;
      if (XQueryPointer(d, DefaultRootWindow(d), &root, &child, &px, &py, &wx, &wy, &mask)) {
        if (moved(px, py)) warped = std::chrono::steady_clock::now();
        enter(px, py);
        placed = inside(px + a.x, py + a.y);
        // Never onto a monitor that the viewer doesn't see. A game that holds the pointer gets every step.
        past = place.part && !locked && !warping(std::chrono::steady_clock::now()) && (placed.x != px + a.x || placed.y != py + a.y);
      }
      if (past) XTestFakeMotionEvent(d, 0, placed.x, placed.y, 0);
      else XTestFakeRelativeMotionEvent(d, a.x, a.y, 0);
      stepped = true;
      break;
    }
    case 8: {
      // Pointer lock in a browser or game re-centres the cursor and reads offsets.
      // Seeing the cursor somewhere we did not put it means that; then viewer
      // positions go in as steps, not as warps that read as huge offsets.
      int x = place.x + (int64_t(a.x) * (w - 1) + 32767) / 65535, y = place.y + (int64_t(a.y) * (h - 1) + 32767) / 65535;
      Window root, child;
      int px, py, wx, wy;
      unsigned mask;
      auto now = std::chrono::steady_clock::now();
      if (XQueryPointer(d, DefaultRootWindow(d), &root, &child, &px, &py, &wx, &wy, &mask)) {
        if (moved(px, py)) warped = now;
        enter(px, py);
      }
      // Right after captured steps nobody holds it any more, and `last` is from before them.
      if (bool after = std::exchange(stepped, false); (locked || (warping(now) && !after)) && last.x >= 0) {
        XTestFakeRelativeMotionEvent(d, x - last.x, y - last.y, 0);
        placed = inside(px + x - last.x, py + y - last.y);
      } else {
        XTestFakeMotionEvent(d, 0, x, y, 0);
        placed = {short(x), short(y)};
      }
      last = {short(x), short(y)};
      break;
    }
    case 2:
    case 5:
      click(a.kind == 5 ? 3 : button(a.key));
      break;
    case 6:
    case 7:
      XTestFakeButtonEvent(d, button(a.key), a.kind == 6, 0);
      break;
    case 3:
      for (int n = wheel.turn(wheel.y, a.y, a); n; n -= n > 0 ? 1 : -1) click(n > 0 ? 4 : 5);
      for (int n = wheel.turn(wheel.x, a.x, a); n; n -= n > 0 ? 1 : -1) click(n > 0 ? 6 : 7);
      wheel.gesture = a.phase == 1 || (wheel.gesture && a.phase != 4);
      break;
    case 11:
    case 12: {
      // A held movement key must survive other keys and mouse motion.
      auto sym = symbol(e);
      auto code = XKeysymToKeycode(d, sym);
      if (!sym || !code) return false;
      bool down = a.kind == 11;
      if (held[code] != down && !XTestFakeKeyEvent(d, code, down, 0)) return false;
      held[code] = down;
      break;
    }
    case 4:
    case 9: {
      auto sym = symbol(e);
      auto key = sym ? XKeysymToKeycode(d, sym) : KeyCode(0);
      if (key && XkbKeycodeToKeysym(d, key, 0, 1) == sym && XkbKeycodeToKeysym(d, key, 0, 0) != sym) e.modifiers |= 8;
      KeySym low, high;
      XConvertCase(sym, &low, &high);
      // With Caps Lock on here it takes Shift for the small letters.
      if (XkbStateRec now; key && low != high && !(e.modifiers & 7) && !XkbGetState(d, XkbUseCoreKbd, &now) && now.locked_mods & LockMask) e.modifiers ^= 8;
      if (!key && !e.hid && e.length == 1 && e.first >= 32) key = borrow(e.first);
      if (!key) {
        policy = next;
        return false;
      }
      KeySym mods[] = {XK_Super_L, XK_Alt_L, XK_Control_L, XK_Shift_L};
      for (int i = 0; i < 4; ++i)
        // One that the person holds stays down after this.
        if (auto code = XKeysymToKeycode(d, mods[i]); e.modifiers & (1 << i) && !this->held[code]) tapped.push_back(code);
      // Another layout's "/" is Shift and 7 there, and would be "?" here.
      if (!(e.modifiers & 8))
        for (auto shift : {XK_Shift_L, XK_Shift_R})
          if (auto code = XKeysymToKeycode(d, shift); this->held[code]) {
            lifted.push_back(code);
            XTestFakeKeyEvent(d, code, False, 0);
          }
      tapped.push_back(key);
      this->held[key] = false; // it goes up after this
      for (auto code : tapped) XTestFakeKeyEvent(d, code, True, 0);
      tappedAt = live_clock() * 1e-9;
      break;
    }
    default:
      return false;
    }
    XFlush(d);
    policy = next;
    return true;
  }
};
