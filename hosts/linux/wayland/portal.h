// The desktop's own way to share a screen, which KDE, GNOME and others have: it asks the
// person once, and remembers the answer (xdg-desktop-portal's RemoteDesktop and ScreenCast).
#pragma once
#include "input.h"
#include <deque>
#include <fcntl.h>
#include <fstream>
#include <functional>
#include <sys/stat.h>
#include <systemd/sd-bus.h>
#include <unistd.h>

struct Portal {
  static constexpr const char *name = "org.freedesktop.portal.Desktop", *path = "/org/freedesktop/portal/desktop",
                              *remote = "org.freedesktop.portal.RemoteDesktop", *cast = "org.freedesktop.portal.ScreenCast";
  sd_bus *bus = nullptr;
  std::string session, parent, link;
  struct Stream {
    uint32_t node = 0, type = 0;
    int x = 0, y = 0, width = 0, height = 0; // in the desktop's units
    std::string id;
  };
  std::vector<Stream> screens;
  uint32_t node = 0; // where absolute motion lands
  bool over = false;          // the person or the desktop ended it
  bool refused = false;       // the person said no
  bool watchOnly = false;     // the desktop withheld the mouse or keyboard
  bool shared = false;        // another viewer window uses this connection
  unsigned asked = 0;

  struct Option { const char *key; char type; uint32_t n; std::string s; };
  using Take = std::function<void(const char *key, sd_bus_message *m)>;

  ~Portal() {
    if (bus && !over && !session.empty()) sd_bus_call_method(bus, name, session.c_str(), "org.freedesktop.portal.Session", "Close", nullptr, nullptr, "");
    sd_bus_flush_close_unref(bus);
    live_clip_free(clip);
  }
  static inline std::atomic<bool> asks{false}; // it gave no leave for the next time
  static std::string kept(bool extra = false) {
    return std::string(getenv("HOME")) + "/.laminar/wayland-permission" + (extra ? "-display" : "");
  }
  uint32_t property(const char *of, const char *what) {
    uint32_t v = 0;
    return sd_bus_get_property_trivial(bus, name, path, of, what, nullptr, 'u', &v) < 0 ? 0 : v;
  }
  // The answer to a question comes later, as a signal.
  struct Answer { bool here = false; uint32_t code = 2; Take take; };
  static int answered(sd_bus_message *m, void *p, sd_bus_error *) {
    auto &a = *static_cast<Answer *>(p);
    a.here = true;
    if (sd_bus_message_read(m, "u", &a.code) < 0 || a.code) return 0;
    return fields(m, a.take);
  }
  static int fields(sd_bus_message *m, const Take &take) {
    if (sd_bus_message_enter_container(m, 'a', "{sv}") < 0) return 0;
    while (sd_bus_message_enter_container(m, 'e', "sv") > 0) {
      const char *key;
      if (sd_bus_message_read(m, "s", &key) < 0) break;
      const char *type;
      if (sd_bus_message_peek_type(m, nullptr, &type) < 0 || sd_bus_message_enter_container(m, 'v', type) < 0) break;
      if (take) take(key, m);
      while (!sd_bus_message_at_end(m, false)) if (sd_bus_message_skip(m, nullptr) < 0) return 0;
      sd_bus_message_exit_container(m), sd_bus_message_exit_container(m);
    }
    sd_bus_message_exit_container(m);
    return 0;
  }
  // Calls a method and waits for its answer. first: the arguments before the options.
  bool ask(const char *of, const char *method, std::vector<Option> options, std::function<void(sd_bus_message *)> first = {}, Take take = {}, int seconds = 10) {
    std::string token = "laminar" + std::to_string(getpid()) + "_" + std::to_string(++asked), me;
    const char *unique;
    if (sd_bus_get_unique_name(bus, &unique) < 0) return false;
    for (me = unique + 1; auto &c : me) if (c == '.') c = '_';
    Answer answer{.take = std::move(take)};
    sd_bus_slot *slot = nullptr;
    sd_bus_message *m = nullptr;
    sd_bus_error e = SD_BUS_ERROR_NULL;
    sd_bus_match_signal(bus, &slot, name, (std::string(path) + "/request/" + me + "/" + token).c_str(), "org.freedesktop.portal.Request", "Response", answered, &answer);
    sd_bus_message_new_method_call(bus, &m, name, path, of, method);
    if (first) first(m);
    options.push_back({"handle_token", 's', 0, token});
    sd_bus_message_open_container(m, 'a', "{sv}");
    for (auto &o : options) {
      if (o.type == 's') sd_bus_message_append(m, "{sv}", o.key, "s", o.s.c_str());
      else if (o.type == 'b') sd_bus_message_append(m, "{sv}", o.key, "b", int(o.n));
      else sd_bus_message_append(m, "{sv}", o.key, "u", o.n);
    }
    sd_bus_message_close_container(m);
    int r = sd_bus_call(bus, m, 0, &e, nullptr);
    if (r < 0) fprintf(stderr, "The desktop refused %s: %s\n", method, e.message ? e.message : strerror(-r));
    auto end = std::chrono::steady_clock::now() + std::chrono::seconds(seconds);
    while (r >= 0 && !answer.here && !over && std::chrono::steady_clock::now() < end)
      if (!(r = sd_bus_process(bus, nullptr))) sd_bus_wait(bus, 200'000);
    if (r >= 0 && answer.code) fprintf(stderr, "%s: %s\n", method, !answer.here ? "no answer from the desktop" : answer.code == 1 ? "refused at the computer" : "the desktop gave up");
    refused = r >= 0 && !over && answer.here && answer.code == 1 && !strcmp(method, "Start");
    sd_bus_error_free(&e), sd_bus_message_unref(m), sd_bus_slot_unref(slot);
    return r >= 0 && answer.here && !answer.code;
  }
  // Clipboard calls share the session's bus. Only their replies come back
  // here. The programs at either end of a pipe may take their time.
  static constexpr const char *clipboard = "org.freedesktop.portal.Clipboard";
  int enabled = 0;
  PortalClip *clip = nullptr;
  uint64_t selection = 0;
  struct Pipe {
    Portal *owner;
    uint64_t change;
    std::string kind;
    uint32_t serial;
  };
  void pipe(uint64_t change, const char *kind, uint32_t serial, bool write) {
    auto p = new Pipe{this, change, write ? kind : "", serial};
    auto received = [](sd_bus_message *m, void *data, sd_bus_error *) {
      auto &p = *static_cast<Pipe *>(data);
      int fd;
      fd = sd_bus_message_read(m, "h", &fd) > 0 ? fcntl(fd, F_DUPFD_CLOEXEC, 3) : -1;
      live_clip_fd(p.owner->clip, p.change, p.kind.empty() ? nullptr : p.kind.c_str(), p.serial, fd);
      return 0;
    };
    sd_bus_slot *slot = nullptr;
    int r = write ? sd_bus_call_method_async(bus, &slot, name, path, clipboard, "SelectionWrite", received, p, "ou", session.c_str(), serial)
                  : sd_bus_call_method_async(bus, &slot, name, path, clipboard, "SelectionRead", received, p, "os", session.c_str(), kind);
    if (r < 0) {
      delete p;
      return;
    }
    sd_bus_slot_set_destroy_callback(slot, [](void *data) { delete static_cast<Pipe *>(data); });
    sd_bus_slot_set_floating(slot, 1);
  }
  void listen() {
    if (!clip) return;
    sd_bus_match_signal_async(bus, nullptr, name, path, clipboard, nullptr, [](sd_bus_message *m, void *p, sd_bus_error *) {
      auto &me = *static_cast<Portal *>(p);
      const char *s, *kind;
      if (sd_bus_message_read(m, "o", &s) <= 0 || s != me.session) return 0;
      if (sd_bus_message_is_signal(m, clipboard, "SelectionOwnerChanged")) {
        std::vector<const char *> kinds;
        int own = 0;
        fields(m, [&](std::string_view key, sd_bus_message *v) {
          if (key == "session_is_owner") sd_bus_message_read(v, "b", &own);
          if (key == "mime_types" && sd_bus_message_enter_container(v, 'a', "s") > 0) {
            while (sd_bus_message_read(v, "s", &kind) > 0) kinds.push_back(kind);
            sd_bus_message_exit_container(v);
          }
        });
        if (!own) live_clip_owner(me.clip, kinds.data(), kinds.size());
      } else if (sd_bus_message_is_signal(m, clipboard, "SelectionTransfer")) {
        uint32_t serial;
        if (sd_bus_message_read(m, "su", &kind, &serial) > 0) me.pipe(me.selection, kind, serial, true);
      }
      return 0;
    }, nullptr, this);
  }
  void copies() {
    live_clip_turn(clip, this, [](void *p, uint64_t change, const char *const *kinds, size_t n) {
      auto &me = *static_cast<Portal *>(p);
      me.selection = change;
      sd_bus_message *m = nullptr;
      if (sd_bus_message_new_method_call(me.bus, &m, name, path, clipboard, "SetSelection") < 0) return;
      sd_bus_message_append(m, "o", me.session.c_str());
      sd_bus_message_open_container(m, 'a', "{sv}");
      sd_bus_message_open_container(m, 'e', "sv");
      sd_bus_message_append(m, "s", "mime_types");
      sd_bus_message_open_container(m, 'v', "as");
      sd_bus_message_open_container(m, 'a', "s");
      for (size_t i = 0; i < n; ++i) sd_bus_message_append(m, "s", kinds[i]);
      for (int i = 0; i < 4; ++i) sd_bus_message_close_container(m);
      sd_bus_message_set_expect_reply(m, 0);
      sd_bus_send(me.bus, m, nullptr);
      sd_bus_message_unref(m);
    }, [](void *p, uint64_t change, const char *kind) {
      static_cast<Portal *>(p)->pipe(change, kind, 0, false);
    }, [](void *p, uint32_t serial, bool ok) {
      auto &me = *static_cast<Portal *>(p);
      sd_bus_call_method_async(me.bus, nullptr, name, path, clipboard, "SelectionWriteDone", nullptr, nullptr, "oub", me.session.c_str(), serial, int(ok));
    });
  }
  // Without a valid saved answer Start can put up the picker again.
  bool granted(const std::string &token) {
    constexpr auto store = "org.freedesktop.impl.portal.PermissionStore";
    return !token.empty() && sd_bus_call_method(bus, store, "/org/freedesktop/impl/portal/PermissionStore",
        store, "Lookup", nullptr, nullptr, "ss", "remote-desktop", token.c_str()) >= 0;
  }
  bool displayGranted() {
    std::string token;
    std::getline(std::ifstream(kept(true)), token);
    return granted(token) && (property(cast, "AvailableSourceTypes") & 4);
  }
  bool open(bool managed, bool fresh = false, bool extra = false) {
    if (sd_bus_open_user(&bus) < 0) return fprintf(stderr, "No session bus\n"), false;
    if (!property(remote, "version") || !property(cast, "version")) return fprintf(stderr, "This desktop has no portal for sharing its screen and taking input\n"), false;
    auto text = [](std::string &to) { return [&to](sd_bus_message *m) { const char *s; if (sd_bus_message_read(m, "s", &s) >= 0) to = s; }; };
    if (!ask(remote, "CreateSession", {{"session_handle_token", 's', 0, "laminar" + std::to_string(getpid())}}, {}, [&](const char *key, sd_bus_message *m) {
          if (std::string_view(key) == "session_handle") text(session)(m);
        }) || session.empty()) return false;
    auto ended = [](sd_bus_message *, void *p, sd_bus_error *) {
      return static_cast<Portal *>(p)->over = true, 0;
    };
    sd_bus_match_signal(bus, nullptr, name, session.c_str(), "org.freedesktop.portal.Session", "Closed", ended, this);
    // A portal that restarts cannot send Closed for its old sessions.
    sd_bus_add_match(bus, nullptr, "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',"
                     "member='NameOwnerChanged',arg0='org.freedesktop.portal.Desktop'", ended, this);
    auto mine = [&](sd_bus_message *m) { sd_bus_message_append(m, "o", session.c_str()); };
    std::string token, grant;
    if (!fresh) {
      std::ifstream file(kept(extra));
      std::getline(file, token);
      std::getline(file, grant);
    }
    if (extra && ((!fresh && !granted(token)) || !(property(cast, "AvailableSourceTypes") & 4))) return false;
    std::vector<Option> devices{{"types", 'u', 3, {}}, {"persist_mode", 'u', 2, {}}};
    if (!token.empty()) devices.push_back({"restore_token", 's', 0, token});
    if (!ask(remote, "SelectDevices", devices, mine)) return false;
    uint32_t cursors = property(cast, "AvailableCursorModes");
    if (!(cursors & 4)) return fprintf(stderr, "This desktop can't send the pointer apart from the picture\n"), false;
    uint32_t type = extra ? 4 : 1;
    if (!ask(cast, "SelectSources", {{"types", 'u', type, {}}, {"multiple", 'b', !extra, {}}, {"cursor_mode", 'u', 4, {}}}, mine)) return false;
    // A saved screen-only grant must be restored exactly as before.
    if (!extra && !managed && (token.empty() || grant == "clipboard"))
      sd_bus_call_method_async(bus, nullptr, name, path, clipboard, "RequestClipboard", nullptr, nullptr, "oa{sv}", session.c_str(), 0);
    if (token.empty()) fprintf(stderr, "Waiting for a yes at the computer: its desktop asks whether to share the screen\n");
    token.clear();
    uint32_t allowed = 0;
    bool started = ask(remote, "Start", {}, [&](sd_bus_message *m) { sd_bus_message_append(m, "os", session.c_str(), ""); }, [&](const char *key, sd_bus_message *m) {
      std::string_view k = key;
      if (k == "devices") sd_bus_message_read(m, "u", &allowed);
      else if (k == "restore_token") text(token)(m);
      else if (k == "clipboard_enabled") sd_bus_message_read(m, "b", &enabled);
      else if (k == "streams") streams(m);
    }, extra && !fresh ? 2 : 300);
    if (!started) return false;
    std::erase_if(screens, [=](auto &s) { return s.type != type && (extra || s.type); });
    if (screens.empty() || (extra && (screens.front().id.empty() || !(allowed & 2)))) return false;
    watchOnly = (allowed & 3) != 3;
    if (watchOnly) fprintf(stderr, "The desktop lets Laminar show the screen, but not use %s\n", allowed & 1 ? "the mouse" : allowed & 2 ? "the keyboard" : "mouse and keyboard");
    if (!extra && !managed && !enabled) fprintf(stderr, "Sharing without the clipboard. To ask for it, run laminar ask or laminar-wayland --ask at this computer.\n");
    // Each token is good once. Keep the old file until a new yes is on disk.
    bool saved = false;
    if (!token.empty()) {
      if (enabled) token += "\nclipboard";
      mkdir((std::string(getenv("HOME")) + "/.laminar").c_str(), 0700);
      auto tmp = kept(extra) + ".XXXXXX";
      if (int fd = mkstemp(tmp.data()); fd >= 0) {
        bool written = write(fd, token.data(), token.size()) == ssize_t(token.size());
        if (close(fd) == 0 && written && !rename(tmp.c_str(), kept(extra).c_str())) saved = true;
        else unlink(tmp.c_str());
      }
      if (!saved) fprintf(stderr, "The desktop's answer couldn't be saved\n");
    }
    if (!extra) asks = !saved;
    return !fresh || saved;
  }
  void streams(sd_bus_message *m) {
    if (sd_bus_message_enter_container(m, 'a', "(ua{sv})") < 0) return;
    while (sd_bus_message_enter_container(m, 'r', "ua{sv}") > 0) {
      Stream s;
      sd_bus_message_read(m, "u", &s.node);
      fields(m, [&](std::string_view k, sd_bus_message *v) {
        if (k == "size") sd_bus_message_read(v, "(ii)", &s.width, &s.height);
        if (k == "position") sd_bus_message_read(v, "(ii)", &s.x, &s.y);
        if (k == "source_type") sd_bus_message_read(v, "u", &s.type);
        if (k == "mapping_id") {
          const char *id;
          if (sd_bus_message_read(v, "s", &id) > 0) s.id = id;
        }
      });
      if (s.node) screens.push_back(s);
      sd_bus_message_exit_container(m);
    }
    sd_bus_message_exit_container(m);
  }
  // PipeWire with nothing in it but this stream. The caller's to close.
  int pictures() {
    sd_bus_message *reply = nullptr;
    int fd = -1, r = parent.empty()
        ? sd_bus_call_method(bus, name, path, cast, "OpenPipeWireRemote", nullptr, &reply, "oa{sv}", session.c_str(), 0)
        : sd_bus_call_method(bus, parent.c_str(), link.c_str(), cast, "OpenPipeWireRemote", nullptr, &reply, "sa{sv}", screens.front().id.c_str(), 0);
    if (r >= 0 && sd_bus_message_read(reply, "h", &fd) >= 0) fd = fcntl(fd, F_DUPFD_CLOEXEC, 3);
    sd_bus_message_unref(reply);
    return fd;
  }
  // Input, one call after the other: the portal takes each on a thread of its own, so of two
  // that it has at once the second may come first, and "Wo" was typed as "WO". What waits
  // meanwhile and only moves the pointer becomes one move.
  enum Kind { Other, Place, Step };
  struct Call { Kind kind; double x, y; sd_bus_message *m; int key = 0; bool down = false; };
  std::deque<Call> line;
  static constexpr int mouse = 1 << 30; // a button's code has this on top, and a character is below 0
  std::vector<int> held;                // whose press went out, but no release yet
  sd_bus_slot *waiting = nullptr; // for this reply
  sd_bus_message *call(const char *method) {
    sd_bus_message *m = nullptr;
    if (!parent.empty()) {
      if (sd_bus_message_new_method_call(bus, &m, parent.c_str(), link.c_str(), remote, method) < 0) return nullptr;
      sd_bus_message_append(m, "s", screens.front().id.c_str());
      return m;
    }
    if (sd_bus_message_new_method_call(bus, &m, name, path, remote, method) < 0) return nullptr;
    sd_bus_message_append(m, "o", session.c_str());
    return m;
  }
  void add(Call i) {
    if (i.kind == Place && !line.empty() && line.back().kind == Step) line.pop_back();
    if (!line.empty() && i.kind && line.back().kind == i.kind) {
      auto &last = line.back();
      if (i.kind == Place) last.x = i.x, last.y = i.y;
      else last.x += i.x, last.y += i.y;
    } else line.push_back(i);
    next();
  }
  template <class... A> void tell(const char *method, const char *types, A... a) {
    auto m = call(method);
    if (!m) return;
    sd_bus_message_append(m, "a{sv}", 0);
    sd_bus_message_append(m, types, a...);
    add({Other, 0, 0, m});
  }
  void press(int key, bool down) {
    auto m = call(key < 0 ? "NotifyKeyboardKeysym" : key & mouse ? "NotifyPointerButton" : "NotifyKeyboardKeycode");
    if (!m) return;
    sd_bus_message_append(m, "a{sv}iu", 0, key < 0 ? -key : key & ~mouse, unsigned(down));
    add({Other, 0, 0, m, key, down});
  }
  void next(bool wait = true) {
    while (!waiting && !line.empty()) {
      auto [kind, x, y, m, key, down] = line.front();
      line.pop_front();
      if (kind && (m = call(kind == Place ? "NotifyPointerMotionAbsolute" : "NotifyPointerMotion"))) {
        sd_bus_message_append(m, "a{sv}", 0);
        if (kind == Place) sd_bus_message_append(m, "u", node);
        sd_bus_message_append(m, "dd", x, y);
      }
      if (!m) continue;
      if (key) std::erase(held, key);
      if (key && down) held.push_back(key);
      if (!wait) sd_bus_message_set_expect_reply(m, 0), sd_bus_send(bus, m, nullptr);
      else if (sd_bus_call_async(bus, &waiting, m, [](sd_bus_message *, void *p, sd_bus_error *) {
            auto me = static_cast<Portal *>(p);
            me->waiting = sd_bus_slot_unref(me->waiting);
            me->next();
            return 0;
          }, this, 1'000'000) < 0) waiting = nullptr;
      sd_bus_message_unref(m);
    }
  }
  // The session is over: what didn't go out yet never does, and what is down comes up. That waits
  // for the answers too, but for a second at most. Then the rest goes out without them.
  void finish() {
    for (auto &i : line) sd_bus_message_unref(i.m);
    line.clear();
    for (auto down = held; !down.empty(); down.pop_back()) press(down.back(), false);
    auto end = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    while (waiting && std::chrono::steady_clock::now() < end)
      if (int r = sd_bus_process(bus, nullptr); r < 0) break;
      else if (!r) sd_bus_wait(bus, 10'000);
    waiting = sd_bus_slot_unref(waiting);
    next(false);
    sd_bus_flush(bus);
  }
  bool turn() { // hears what the desktop has to say
    int r;
    while ((r = sd_bus_process(bus, nullptr)) > 0) {}
    if (clip && !over) copies();
    return r >= 0 && !over;
  }
};

struct Asked : Hand {
  Portal &portal;
  explicit Asked(Portal &p) : portal(p) {}
  ~Asked() { finish(); }
  void finish() override { portal.finish(); }
  // GNOME makes its mouse and keyboard at the first use. On a computer without any, programs
  // only listen from then on and would miss the first letter or click.
  void wake() {
    step(0, 0);
    press(KEY_LEFTSHIFT, true), press(KEY_LEFTSHIFT, false);
    flush();
  }
  void click(unsigned n, bool down) override { portal.press(Portal::mouse | int(button(n)), down); }
  bool here = false;
  bool pixels = strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "GNOME");
  void place(double x, double y) override {
    if (!pixels) return portal.add({Portal::Place, x * width / w, y * height / h, nullptr});
    // Mutter wants stream pixels, but the portal checks against logical
    // dimensions. Beyond that rectangle finish the move in desktop units.
    double u = std::min(x, width - 1.), v = std::min(y, height - 1.);
    // Crossing into GNOME's top bar can trap the pointer at the edge
    // between monitors. Enter below it, keeping this move separate
    // even when another call is waiting for the portal.
    if (!here && (portal.screens.size() > 1 || !portal.parent.empty()) && y < 32 * h / height)
      portal.tell("NotifyPointerMotionAbsolute", "udd", portal.node, u, std::min(64. * h / height, height - 1.));
    here = true;
    portal.add({Portal::Place, u, v, nullptr});
    if (u != x || v != y) step((x - u) * width / w, (y - v) * height / h);
  }
  void step(double dx, double dy) override { portal.add({Portal::Step, dx, dy, nullptr}); }
  // KDE's portal turns the up and down of a glide round, and of a click it makes a tenth of one
  // (xdg-desktop-portal-kde 6.8.4). So it gets clicks as glides, and these the other way up.
  bool kde = strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "KDE");
  void turn(bool across, int n) override {
    if (kde) glide(across ? n * 40 : 0, across ? 0 : n * 40, true); // a click is 40 points
    else portal.tell("NotifyPointerAxisDiscrete", "ui", unsigned(across), -n);
  }
  void glide(double dx, double dy, bool end) override {
    auto m = portal.call("NotifyPointerAxis");
    if (!m) return;
    sd_bus_message_append(m, "a{sv}dd", 1, "finish", "b", int(end), -dx * units, (kde ? dy : -dy) * units);
    portal.add({Portal::Other, 0, 0, m});
  }
  void press(int key, bool down) override { portal.press(key, down); }
  bool flush() override { return sd_bus_flush(portal.bus) >= 0; }
  std::vector<int> chord(Injection e) override {
    auto sym = Input::symbol(e);
    bool shift = e.modifiers & 8;
    if (auto c = character(e); !e.hid && c) {
      if (c < 32) return {};
      sym = xkb_utf32_to_keysym(c);
    } else if (sym && sym < 128 && shift) sym = upper(sym), shift = false;
    auto all = modifiers(e.modifiers);
    if (shift) all.push_back(KEY_LEFTSHIFT);
    // A character as itself, wherever the layout has it. Other keys by their place.
    int code = e.hid && sym >= 128 ? Keys::place(e.hid) : -int(sym);
    if (!code) return {};
    all.push_back(code);
    return all;
  }
};
