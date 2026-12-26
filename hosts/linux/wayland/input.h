// The viewer's mouse and keyboard, through wlr-virtual-pointer and virtual-keyboard. The
// desktop takes them like a device of its own, so nothing here needs /dev/uinput or a prompt.
#pragma once
#include "desk.h"
#include "hold.h"
#include "../input.h"
#include <linux/input-event-codes.h>
#include <map>
#include <sys/mman.h>
#include <xkbcommon/xkbcommon.h>

struct Keys {
  // The keyboard's own code for a USB usage: the key in that place, whatever is printed on it.
  static unsigned place(unsigned k) {
    static constexpr uint8_t code[] = {
        KEY_A, KEY_B, KEY_C, KEY_D, KEY_E, KEY_F, KEY_G, KEY_H, KEY_I, KEY_J, KEY_K, KEY_L, KEY_M, KEY_N, KEY_O, KEY_P, KEY_Q, KEY_R,
        KEY_S, KEY_T, KEY_U, KEY_V, KEY_W, KEY_X, KEY_Y, KEY_Z, KEY_1, KEY_2, KEY_3, KEY_4, KEY_5, KEY_6, KEY_7, KEY_8, KEY_9, KEY_0,
        KEY_ENTER, KEY_ESC, KEY_BACKSPACE, KEY_TAB, KEY_SPACE, KEY_MINUS, KEY_EQUAL, KEY_LEFTBRACE, KEY_RIGHTBRACE, KEY_BACKSLASH,
        KEY_BACKSLASH, KEY_SEMICOLON, KEY_APOSTROPHE, KEY_GRAVE, KEY_COMMA, KEY_DOT, KEY_SLASH, KEY_CAPSLOCK, KEY_F1, KEY_F2, KEY_F3,
        KEY_F4, KEY_F5, KEY_F6, KEY_F7, KEY_F8, KEY_F9, KEY_F10, KEY_F11, KEY_F12, KEY_SYSRQ, KEY_SCROLLLOCK, KEY_PAUSE, KEY_INSERT,
        KEY_HOME, KEY_PAGEUP, KEY_DELETE, KEY_END, KEY_PAGEDOWN, KEY_RIGHT, KEY_LEFT, KEY_DOWN, KEY_UP, KEY_NUMLOCK, KEY_KPSLASH,
        KEY_KPASTERISK, KEY_KPMINUS, KEY_KPPLUS, KEY_KPENTER, KEY_KP1, KEY_KP2, KEY_KP3, KEY_KP4, KEY_KP5, KEY_KP6, KEY_KP7, KEY_KP8,
        KEY_KP9, KEY_KP0, KEY_KPDOT, KEY_102ND, KEY_COMPOSE, 0, KEY_KPEQUAL, KEY_F13, KEY_F14, KEY_F15, KEY_F16, KEY_F17, KEY_F18, KEY_F19, KEY_F20};
    static constexpr uint8_t mods[] = {KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_LEFTALT, KEY_LEFTMETA, KEY_RIGHTCTRL, KEY_RIGHTSHIFT, KEY_RIGHTALT, KEY_RIGHTMETA};
    if (k >= 4 && k < 4 + sizeof code) return code[k - 4];
    return k >= 224 && k < 232 ? mods[k - 224] : 0;
  }
  Desk &desk;
  zwp_virtual_keyboard_v1 *board = nullptr;
  xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
  xkb_keymap *map = nullptr;
  xkb_state *state = nullptr;
  std::string text; // the map as the desktop gave it, or ours
  struct At { unsigned code, mods; }; // mods as a mask of the map's
  std::map<xkb_keysym_t, At> where;   // the easiest way to type each character
  // Characters that the layout lacks, as dictation may type, on keys it doesn't use. Each new
  // one means a new map, which programs take over at once, so the last ones stay.
  std::vector<xkb_keysym_t> spare;
  static constexpr unsigned first = 192, most = 16; // codes 184 to 199 less 8, which few layouts name

  explicit Keys(Desk &d) : desk(d) {
    // The person's own layout, if the desktop has a keyboard.
    if (desk.seat && desk.seatHas & WL_SEAT_CAPABILITY_KEYBOARD) {
      auto k = wl_seat_get_keyboard(desk.seat);
      static const wl_keyboard_listener listen{
          [](void *s, auto *, uint32_t format, int fd, uint32_t size) {
            auto p = mmap(nullptr, size, PROT_READ, MAP_PRIVATE, fd, 0);
            if (format == WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 && p != MAP_FAILED)
              static_cast<Keys *>(s)->text.assign(static_cast<char *>(p), strnlen(static_cast<char *>(p), size));
            if (p != MAP_FAILED) munmap(p, size);
            close(fd);
          },
          [](void *, auto *, uint32_t, wl_surface *, wl_array *) {}, [](void *, auto *, uint32_t, wl_surface *) {},
          [](void *, auto *, uint32_t, uint32_t, uint32_t, uint32_t) {},
          [](void *, auto *, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t) {}, [](void *, auto *, int32_t, int32_t) {}};
      wl_keyboard_add_listener(k, &listen, this);
      wl_display_roundtrip(desk.d);
      wl_keyboard_release(k);
    }
    board = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(desk.keyboards, desk.seat);
    use(text);
  }
  ~Keys() {
    if (board) zwp_virtual_keyboard_v1_destroy(board);
    if (state) xkb_state_unref(state);
    if (map) xkb_keymap_unref(map);
    if (context) xkb_context_unref(context);
  }
  bool use(const std::string &from) {
    auto next = from.empty() ? xkb_keymap_new_from_names(context, nullptr, XKB_KEYMAP_COMPILE_NO_FLAGS)
                             : xkb_keymap_new_from_string(context, from.c_str(), XKB_KEYMAP_FORMAT_TEXT_V1, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!next) return false;
    auto s = xkb_keymap_get_as_string(next, XKB_KEYMAP_FORMAT_TEXT_V1);
    size_t size = strlen(s) + 1;
    int fd = memfd_create("laminar-keys", MFD_CLOEXEC);
    bool ok = fd >= 0 && write(fd, s, size) == ssize_t(size);
    if (ok) {
      zwp_virtual_keyboard_v1_keymap(board, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, size);
      wl_display_flush(desk.d);
      if (text.empty()) text = s;
    }
    if (fd >= 0) close(fd);
    ::free(s);
    if (!ok) return xkb_keymap_unref(next), false;
    auto fresh = xkb_state_new(next);
    if (state) { // keys that are down stay down
      xkb_state_update_mask(fresh, xkb_state_serialize_mods(state, XKB_STATE_MODS_DEPRESSED), 0, xkb_state_serialize_mods(state, XKB_STATE_MODS_LOCKED), 0, 0, 0);
      xkb_state_unref(state);
    }
    if (map) xkb_keymap_unref(map);
    map = next, state = fresh;
    where.clear();
    for (auto code = xkb_keymap_min_keycode(map); code <= xkb_keymap_max_keycode(map); ++code)
      for (unsigned level = 0; level < xkb_keymap_num_levels_for_key(map, code, 0); ++level) {
        const xkb_keysym_t *syms;
        xkb_mod_mask_t masks[8];
        if (xkb_keymap_key_get_syms_by_level(map, code, 0, level, &syms) != 1) continue;
        auto n = xkb_keymap_key_get_mods_for_level(map, code, 0, level, masks, 8);
        // Without Caps Lock: whether that is on is the person's business.
        auto caps = 1u << xkb_keymap_mod_get_index(map, XKB_MOD_NAME_CAPS);
        for (size_t i = 0; i < n; ++i)
          if (!(masks[i] & caps)) {
            if (auto [at, added] = where.try_emplace(syms[0], At{code - 8, masks[i]}); !added && __builtin_popcount(masks[i]) < __builtin_popcount(at->second.mods)) at->second = {code - 8, masks[i]};
            break;
          }
      }
    return true;
  }
  // Puts a character that the layout lacks on a key, and says where it is then.
  const At *lend(xkb_keysym_t sym) {
    if (spare.size() == most) spare.erase(spare.begin());
    spare.push_back(sym);
    // After the last of these blocks a second one adds to it.
    std::string codes, symbols;
    for (unsigned i = 0; i < spare.size(); ++i) {
      char name[64];
      xkb_keysym_get_name(spare[i], name, sizeof name);
      auto key = "<LA" + std::string(1, char('A' + i)) + ">";
      codes += key + " = " + std::to_string(first + i) + ";\n";
      symbols += "key " + key + " { [ " + name + " ] };\n";
    }
    auto with = [](std::string s, const char *block, const std::string &more) {
      auto at = s.find(block);
      auto end = at == s.npos ? at : s.find("\n};", at);
      return end == s.npos ? s : s.insert(end + 1, more);
    };
    if (!use(with(with(text, "xkb_keycodes", codes), "xkb_symbols", symbols))) return nullptr;
    auto it = where.find(sym);
    return it == where.end() ? nullptr : &it->second;
  }
  const At *find(xkb_keysym_t sym) {
    auto it = where.find(sym);
    return it == where.end() ? nullptr : &it->second;
  }
  static uint32_t clock() { return uint32_t(live_clock() / 1'000'000); }
  void tell() { // which of Shift, Control and the like are down: the desktop doesn't work it out
    zwp_virtual_keyboard_v1_modifiers(board, xkb_state_serialize_mods(state, XKB_STATE_MODS_DEPRESSED), xkb_state_serialize_mods(state, XKB_STATE_MODS_LATCHED),
                                      xkb_state_serialize_mods(state, XKB_STATE_MODS_LOCKED), xkb_state_serialize_layout(state, XKB_STATE_LAYOUT_EFFECTIVE));
  }
  void press(unsigned code, bool down) {
    zwp_virtual_keyboard_v1_key(board, clock(), code, down ? WL_KEYBOARD_KEY_STATE_PRESSED : WL_KEYBOARD_KEY_STATE_RELEASED);
    if (xkb_state_update_key(state, code + 8, down ? XKB_KEY_DOWN : XKB_KEY_UP) & (XKB_STATE_MODS_DEPRESSED | XKB_STATE_MODS_LATCHED | XKB_STATE_MODS_LOCKED)) tell();
  }
};

// What the viewer's mouse and keyboard do, whichever way the desktop takes it.
struct Hand {
  InputPolicy policy{};
  std::array<bool, 256> held{};
  Wheel wheel{};
  unsigned w = 1, h = 1;          // the picture, in dots
  int width = 1, height = 1;      // the same in the desktop's units
  double x = -1, y = -1;          // where we last put the pointer, in dots, or -1
  Hold hold;
  void output(const Desk::Output &o) {
    bool hypr = getenv("HYPRLAND_INSTANCE_SIGNATURE");
    if (hypr || strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "KDE")) hold.check(hypr, o.x, o.y);
  }
  std::vector<int> tapped{};      // down now, released in reverse. Below 0: a character
  double tappedAt = 0;

  virtual ~Hand() = default;      // the way's own calls finish()
  virtual void finish() { lift(); } // the session is over
  virtual void click(unsigned n, bool down) = 0;
  virtual void place(double x, double y) = 0;
  virtual void step(double dx, double dy) = 0;
  virtual void turn(bool across, int clicks) = 0; // the wheel, up and left above 0
  virtual void glide(double dx, double dy, bool end) = 0; // a trackpad, the same way round, in points
  // Wayland's programs take 10 of its units for a click of a wheel (Qt, Chromium), and Laminar's
  // viewers send 40 points for one. As units, the points scrolled a page four times as far.
  static constexpr double units = 10. / 40;
  virtual void press(int key, bool down) = 0;
  // The keys for a character or a key with Shift and the like. Empty: it can't be typed.
  virtual std::vector<int> chord(Injection e) = 0;
  virtual bool flush() = 0;

  static unsigned button(unsigned n) { return std::array{BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA}[n]; }
  void untap() {
    for (; !tapped.empty(); tapped.pop_back()) press(tapped.back(), false);
  }
  void release(double now) {
    if (!tapped.empty() && now - tappedAt >= Input::TAP) untap();
    auto down = policy.buttons;
    if (live_drag_expired(&policy, now))
      for (unsigned n = 0; n < MOUSE_BUTTONS; ++n)
        if (down >> n & 1) click(n, false);
    flush();
  }
  void lift() { // everything that is down
    release(1e30);
    for (unsigned code = 0; code < held.size(); ++code)
      if (held[code]) press(code, false);
    held = {};
    flush();
  }
  static std::vector<int> modifiers(unsigned m) {
    std::vector<int> keys;
    for (int i = 0; i < 3; ++i)
      if (m & (1 << i)) keys.push_back(std::array{KEY_LEFTMETA, KEY_LEFTALT, KEY_LEFTCTRL}[i]);
    return keys;
  }
  static unsigned character(Injection e) { // Unicode, or 0
    return e.length == 2 ? 0x10000 + ((e.first - 0xd800) << 10) + (e.second - 0xdc00) : e.length ? unsigned(e.first) : 0;
  }
  bool inject(Action a) {
    Injection e{};
    InputPolicy next = policy;
    if (!live_translate(&next, a, live_clock() * 1e-9, &e)) {
      policy = next;
      return false;
    }
    if (a.kind != 1 && a.kind != 8) untap(); // whatever comes next comes after it
    switch (a.kind) {
    case 1:
      hold.motion(a.x, a.y);
      step(a.x, a.y);
      if (x >= 0) x = std::clamp(x + a.x, 0., w - 1.), y = std::clamp(y + a.y, 0., h - 1.);
      break;
    case 8: {
      double nx = double(a.x) * (w - 1) / 65535, ny = double(a.y) * (h - 1) / 65535;
      // To a program that holds the pointer only steps mean something.
      if (hold.hidden && x >= 0 && (hold.locked || std::max(std::abs(nx - x), std::abs(ny - y)) < 100)) {
        hold.motion(nx - x, ny - y);
        step((nx - x) * width / w, (ny - y) * height / h);
      } else place(nx, ny);
      x = nx, y = ny;
      break;
    }
    case 2:
    case 5:
      click(a.kind == 5 ? 1 : a.key, true), click(a.kind == 5 ? 1 : a.key, false);
      break;
    case 6:
    case 7:
      click(a.key, a.kind == 6);
      break;
    case 3:
      if (wheel.gesture || a.phase == 1) {
        if (a.x || a.y || a.phase == 4) glide(a.x, a.y, a.phase == 4);
      } else {
        // As in the X11 host one click is 40 points.
        if (int n = wheel.turn(wheel.y, a.y, a)) turn(false, n);
        if (int n = wheel.turn(wheel.x, a.x, a)) turn(true, n);
      }
      wheel.gesture = a.phase == 1 || (wheel.gesture && a.phase != 4);
      break;
    case 11:
    case 12: {
      auto code = Keys::place(e.hid);
      if (!code) return false;
      bool down = a.kind == 11;
      if (held[code] != down) press(code, down);
      held[code] = down;
      break;
    }
    case 4:
    case 9: {
      tapped = chord(e);
      if (tapped.empty()) return policy = next, false;
      for (auto key : tapped) press(key, true);
      tappedAt = live_clock() * 1e-9;
      break;
    }
    default:
      return false;
    }
    if (!flush()) return false;
    policy = next;
    return true;
  }
  // What Shift makes of a character on the keyboard that core has in mind, a US one.
  static xkb_keysym_t upper(xkb_keysym_t c) {
    if (c >= 'a' && c <= 'z') return c - 32;
    static constexpr std::string_view plain = "1234567890-=[]\\;'`,./", shifted = "!@#$%^&*()_+{}|:\"~<>?";
    auto at = plain.find(char(c));
    return at == plain.npos ? c : xkb_keysym_t(shifted[at]);
  }
};

// Through wlr-virtual-pointer and virtual-keyboard, straight into the desktop.
struct Straight : Hand {
  Desk desk;
  std::unique_ptr<Keys> keys;
  zwlr_virtual_pointer_v1 *mouse = nullptr;

  bool open(const std::string &output) {
    if (!desk.lacks().empty()) return false;
    auto o = desk.find(output);
    if (!o) return false;
    if (o->width && o->height) width = o->width, height = o->height;
    mouse = zwlr_virtual_pointer_manager_v1_get_version(desk.pointers) >= 2
                ? zwlr_virtual_pointer_manager_v1_create_virtual_pointer_with_output(desk.pointers, desk.seat, o->it)
                : zwlr_virtual_pointer_manager_v1_create_virtual_pointer(desk.pointers, desk.seat);
    keys = std::make_unique<Keys>(desk);
    return desk.turn(0) && keys->map;
  }
  ~Straight() {
    if (!mouse) return;
    if (keys) lift();
    wl_display_roundtrip(desk.d);
    keys.reset();
    zwlr_virtual_pointer_v1_destroy(mouse);
  }
  static uint32_t clock() { return Keys::clock(); }
  void click(unsigned n, bool down) override {
    zwlr_virtual_pointer_v1_button(mouse, clock(), button(n), down ? WL_POINTER_BUTTON_STATE_PRESSED : WL_POINTER_BUTTON_STATE_RELEASED);
    zwlr_virtual_pointer_v1_frame(mouse);
  }
  void place(double x, double y) override {
    zwlr_virtual_pointer_v1_motion_absolute(mouse, clock(), uint32_t(x * 16), uint32_t(y * 16), w * 16, h * 16);
    zwlr_virtual_pointer_v1_frame(mouse);
  }
  void step(double dx, double dy) override {
    zwlr_virtual_pointer_v1_motion(mouse, clock(), wl_fixed_from_double(dx), wl_fixed_from_double(dy));
    zwlr_virtual_pointer_v1_frame(mouse);
  }
  void turn(bool across, int n) override {
    zwlr_virtual_pointer_v1_axis_source(mouse, WL_POINTER_AXIS_SOURCE_WHEEL);
    zwlr_virtual_pointer_v1_axis_discrete(mouse, clock(), across, wl_fixed_from_double(-15. * n), -n);
    zwlr_virtual_pointer_v1_frame(mouse);
  }
  void glide(double dx, double dy, bool end) override {
    zwlr_virtual_pointer_v1_axis_source(mouse, WL_POINTER_AXIS_SOURCE_FINGER);
    if (dy) zwlr_virtual_pointer_v1_axis(mouse, clock(), WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(-dy * units));
    if (dx) zwlr_virtual_pointer_v1_axis(mouse, clock(), WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(-dx * units));
    if (end)
      for (auto axis : {WL_POINTER_AXIS_VERTICAL_SCROLL, WL_POINTER_AXIS_HORIZONTAL_SCROLL}) zwlr_virtual_pointer_v1_axis_stop(mouse, clock(), axis);
    zwlr_virtual_pointer_v1_frame(mouse);
  }
  void press(int key, bool down) override { keys->press(key, down); }
  bool flush() override { return wl_display_flush(desk.d) >= 0 || errno == EAGAIN; }
  std::vector<int> chord(Injection e) override {
    auto sym = Input::symbol(e);
    bool shift = e.modifiers & 8;
    if (e.hid && shift && sym < 128) sym = upper(sym); // core says which key and Shift. Ours may have that character elsewhere
    const Keys::At *at = sym ? keys->find(sym) : nullptr;
    if (auto c = character(e); !e.hid && c) {
      if (c < 32) return {};
      sym = xkb_utf32_to_keysym(c);
      if (!(at = keys->find(sym))) at = keys->lend(sym);
    }
    unsigned code = at ? at->code : Keys::place(e.hid), mods = at ? at->mods : 0;
    if (!code) return {};
    auto bit = 1u << xkb_keymap_mod_get_index(keys->map, XKB_MOD_NAME_SHIFT);
    if (shift && (!at || sym >= 128)) mods |= bit;
    auto all = modifiers(e.modifiers);
    if (mods & bit) all.push_back(KEY_LEFTSHIFT);
    if (mods & 0x80) all.push_back(KEY_RIGHTALT); // AltGr, which layouts have on Mod5
    all.push_back(code);
    return all;
  }
};
