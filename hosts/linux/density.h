// How large the desktop draws, for a viewer whose display is dense: text and
// buttons at 200%, or they come out half as large as on the viewer's own desktop.
// Included by main.cpp.
//
// GTK programs, Firefox and Chrome among them, follow a set of settings on a window
// that belongs to the desktop (the XSETTINGS specification), at once and while they
// run. GNOME, Xfce and most others keep one; without a desktop it is ours. We change
// only the scale in it. Programs that look once, at their start, read Xft.dpi.
//
// What was there before is noted on the screen itself. So it survives a crash of this
// host, and is gone with the desktop it belongs to.
#pragma once
#include <X11/Xatom.h>
#include <cstdint>
#include <map>
#include <sstream>
#include <string>
#include <vector>

struct Density {
  using Set = std::map<std::string, std::vector<uint8_t>>; // a setting's name; its type, then its last change and value as they are kept
  static constexpr const char *NAMES[] = {"Gdk/WindowScalingFactor", "Gdk/UnscaledDPI", "Xft/DPI"};
  Display *d;
  Atom owner, kept, before;
  Window ours = 0;
  explicit Density(Display *display)
      : d(display), owner(XInternAtom(d, ("_XSETTINGS_S" + std::to_string(DefaultScreen(d))).c_str(), False)),
        kept(XInternAtom(d, "_XSETTINGS_SETTINGS", False)), before(XInternAtom(d, "_LAMINAR_DENSITY", False)) {}

  std::vector<uint8_t> read(Window w, Atom name, Atom type) {
    Atom got;
    int format;
    unsigned long n = 0, rest;
    unsigned char *p = nullptr;
    std::vector<uint8_t> bytes;
    if (!XGetWindowProperty(d, w, name, 0, 1 << 20, False, type, &got, &format, &n, &rest, &p) && got == type && format == 8)
      bytes.assign(p, p + n);
    if (p) XFree(p);
    return bytes;
  }
  static uint32_t number(const std::vector<uint8_t> &b, size_t at) {
    uint32_t v = 0;
    if (at + 4 <= b.size()) memcpy(&v, &b[at], 4);
    return v;
  }
  static void add(std::vector<uint8_t> &b, uint32_t v) { b.insert(b.end(), reinterpret_cast<uint8_t *>(&v), reinterpret_cast<uint8_t *>(&v) + 4); }
  static size_t round(size_t n) { return (n + 3) / 4 * 4; }

  // False if it isn't written as we expect: then it stays as it is.
  static bool parse(const std::vector<uint8_t> &b, Set &set) {
    if (b.size() < 12 || b[0]) return false; // least significant byte first, as this computer writes
    size_t at = 12;
    for (uint32_t i = number(b, 8); i; --i) {
      if (at + 4 > b.size() || b[at] > 2) return false;
      size_t name = b[at + 2] | b[at + 3] << 8, value = at + 4 + round(name);
      size_t length = 4 + (b[at] == 1 ? 4 + round(number(b, value + 4)) : b[at] ? 8 : 4);
      if (value + length > b.size()) return false;
      std::vector<uint8_t> v(b.begin() + value, b.begin() + value + length);
      v.insert(v.begin(), b[at]);
      set[std::string(b.begin() + at + 4, b.begin() + at + 4 + name)] = v;
      at = value + length;
    }
    return true;
  }
  static std::vector<uint8_t> write(const Set &set, uint32_t serial) {
    std::vector<uint8_t> b(4);
    add(b, serial), add(b, set.size());
    for (auto &[name, v] : set) {
      b.insert(b.end(), {v[0], 0, uint8_t(name.size()), uint8_t(name.size() >> 8)});
      b.insert(b.end(), name.begin(), name.end());
      b.resize(round(b.size()));
      b.insert(b.end(), v.begin() + 1, v.end());
    }
    return b;
  }
  static int get(const Set &set, const char *name, int otherwise) {
    auto i = set.find(name);
    return i == set.end() || i->second[0] ? otherwise : int(number(i->second, 5));
  }
  // Sets a number, or with -1 takes the setting out.
  static void put(Set &set, const char *name, int value, uint32_t serial) {
    if (get(set, name, -1) == value) return;
    set.erase(name);
    if (value < 0) return;
    auto &v = set[name] = {0};
    add(v, serial), add(v, value);
  }

  // Changes the settings in one step, so that the desktop can't change them in between.
  template <class F> bool change(F f) {
    struct Grab {
      Display *d;
      ~Grab() { XUngrabServer(d), XSync(d, False); }
    } grab{d};
    XGrabServer(d);
    auto w = XGetSelectionOwner(d, owner);
    Set all;
    std::vector<uint8_t> old;
    if (w && !parse(old = read(w, kept, kept), all)) return false;
    auto serial = number(old, 4) + 1;
    auto was = all;
    if (!f(all, w, serial) || was == all) return true;
    auto now = write(all, serial);
    if (!w) w = ours = XCreateSimpleWindow(d, DefaultRootWindow(d), -1, -1, 1, 1, 0, 0, 0);
    XChangeProperty(d, w, kept, kept, 8, PropModeReplace, now.data(), now.size());
    if (w != ours || !old.empty()) return true;
    XSetSelectionOwner(d, owner, w, CurrentTime);
    XEvent e{};
    e.xclient.type = ClientMessage, e.xclient.window = DefaultRootWindow(d), e.xclient.format = 32;
    e.xclient.message_type = XInternAtom(d, "MANAGER", False);
    e.xclient.data.l[1] = owner, e.xclient.data.l[2] = w;
    XSendEvent(d, DefaultRootWindow(d), False, StructureNotifyMask, &e);
    return true;
  }
  // Draws at this scale. True if it was another.
  bool set(int scale) {
    int was = scale;
    change([&](Set &all, Window w, uint32_t serial) {
      // Without a desktop, large text among the X resources is how someone asks for 200%.
      int text = starters(), dpi = get(all, "Xft/DPI", 0);
      if (dpi <= 0) dpi = text > 0 ? text * 1024 : 96 * 1024;
      was = std::max(1, get(all, "Gdk/WindowScalingFactor", !w && dpi >= 144 * 1024 ? 2 : 1));
      if (was == scale) return false;
      if (read(DefaultRootWindow(d), before, XA_STRING).empty()) {
        std::string note;
        for (auto name : NAMES) note += std::to_string(get(all, name, -1)) + " ";
        note += std::to_string(text) + " " + std::to_string(was);
        XChangeProperty(d, DefaultRootWindow(d), before, XA_STRING, 8, PropModeReplace, reinterpret_cast<const uint8_t *>(note.data()), note.size());
      }
      // The size of text at 100%, in 1/1024 of a dot per inch. A desktop at 200% has it doubled.
      int one = get(all, "Gdk/UnscaledDPI", 0);
      if (one <= 0) one = dpi / was;
      int now[] = {scale, one, one * scale};
      for (int i = 0; i < 3; ++i) put(all, NAMES[i], now[i], serial);
      starters(one * scale / 1024);
      return true;
    });
    return was != scale;
  }
  bool changed() { return !read(DefaultRootWindow(d), before, XA_STRING).empty(); }
  // The scale now against the desktop's own.
  double ratio() {
    auto note = read(DefaultRootWindow(d), before, XA_STRING);
    int skip, own = 0;
    std::istringstream(std::string(note.begin(), note.end())) >> skip >> skip >> skip >> skip >> own;
    Set all;
    auto w = XGetSelectionOwner(d, owner);
    if (own <= 0 || !w || !parse(read(w, kept, kept), all)) return 1;
    return double(get(all, NAMES[0], own)) / own;
  }
  // As it was before the first change. True if there was one.
  bool back() {
    auto note = read(DefaultRootWindow(d), before, XA_STRING);
    if (note.empty()) return false;
    int was[4] = {-1, -1, -1, -1};
    std::istringstream(std::string(note.begin(), note.end())) >> was[0] >> was[1] >> was[2] >> was[3];
    change([&](Set &all, Window w, uint32_t serial) {
      // Programs keep the last scale they were told, so without a desktop ours stays and says the old one.
      if ((!w || w == ours) && was[0] < 0) {
        int text = was[3] > 0 ? was[3] : 96;
        was[0] = text >= 144 ? 2 : 1, was[2] = text * 1024, was[1] = was[2] / was[0];
      }
      for (int i = 0; i < 3; ++i) put(all, NAMES[i], was[i], serial);
      return true;
    });
    starters(was[3]);
    XDeleteProperty(d, DefaultRootWindow(d), before);
    XSync(d, False);
    return true;
  }
  // Xft.dpi among the X resources, or -1. With a number it is set, with -1 taken out.
  int starters(int dpi = 0) {
    auto root = DefaultRootWindow(d);
    auto b = read(root, XA_RESOURCE_MANAGER, XA_STRING);
    std::string all(b.begin(), b.end()), lines;
    int was = -1;
    for (size_t at = 0; at < all.size();) {
      auto end = std::min(all.find('\n', at), all.size() - 1) + 1;
      auto line = all.substr(at, end - at);
      if (line.rfind("Xft.dpi:", 0)) lines += line;
      else was = atoi(line.c_str() + 8);
      at = end;
    }
    if (!dpi) return was;
    if (!lines.empty() && lines.back() != '\n') lines += '\n';
    if (dpi > 0) lines += "Xft.dpi:\t" + std::to_string(dpi) + "\n";
    XChangeProperty(d, root, XA_RESOURCE_MANAGER, XA_STRING, 8, PropModeReplace, reinterpret_cast<const uint8_t *>(lines.data()), lines.size());
    return was;
  }
};
