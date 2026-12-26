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
  std::string session;
  uint32_t node = 0;          // of the screen's pictures in PipeWire
  int width = 0, height = 0;  // in the desktop's units, if it says
  std::string id;             // of the monitor, if it says
  bool over = false;          // the person or the desktop ended it
  bool refused = false;       // the person said no
  unsigned asked = 0;

  struct Option { const char *key; char type; uint32_t n; std::string s; };
  using Take = std::function<void(const char *key, sd_bus_message *m)>;

  ~Portal() {
    if (bus && !session.empty()) sd_bus_call_method(bus, name, session.c_str(), "org.freedesktop.portal.Session", "Close", nullptr, nullptr, "");
    sd_bus_flush_close_unref(bus);
  }
  static inline std::atomic<bool> asks{false}; // it gave no leave for the next time
  static std::string kept() { return std::string(getenv("HOME")) + "/.laminar/wayland-permission"; }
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
    if (sd_bus_message_enter_container(m, 'a', "{sv}") < 0) return 0;
    while (sd_bus_message_enter_container(m, 'e', "sv") > 0) {
      const char *key;
      if (sd_bus_message_read(m, "s", &key) < 0) break;
      const char *type;
      if (sd_bus_message_peek_type(m, nullptr, &type) < 0 || sd_bus_message_enter_container(m, 'v', type) < 0) break;
      if (a.take) a.take(key, m);
      while (!sd_bus_message_at_end(m, false)) if (sd_bus_message_skip(m, nullptr) < 0) return 0;
      sd_bus_message_exit_container(m), sd_bus_message_exit_container(m);
    }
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
    refused = r >= 0 && answer.here && answer.code == 1;
    sd_bus_error_free(&e), sd_bus_message_unref(m), sd_bus_slot_unref(slot);
    return r >= 0 && answer.here && !answer.code;
  }
  bool open() {
    if (sd_bus_open_user(&bus) < 0) return fprintf(stderr, "No session bus\n"), false;
    if (!property(remote, "version") || !property(cast, "version")) return fprintf(stderr, "This desktop has no portal for sharing its screen and taking input\n"), false;
    auto text = [](std::string &to) { return [&to](sd_bus_message *m) { const char *s; if (sd_bus_message_read(m, "s", &s) >= 0) to = s; }; };
    if (!ask(remote, "CreateSession", {{"session_handle_token", 's', 0, "laminar" + std::to_string(getpid())}}, {}, [&](const char *key, sd_bus_message *m) {
          if (std::string_view(key) == "session_handle") text(session)(m);
        }) || session.empty()) return false;
    sd_bus_match_signal(bus, nullptr, name, session.c_str(), "org.freedesktop.portal.Session", "Closed", [](sd_bus_message *, void *p, sd_bus_error *) {
      return static_cast<Portal *>(p)->over = true, 0;
    }, this);
    auto mine = [&](sd_bus_message *m) { sd_bus_message_append(m, "o", session.c_str()); };
    std::string token;
    std::getline(std::ifstream(kept()), token);
    std::vector<Option> devices{{"types", 'u', 3, {}}, {"persist_mode", 'u', 2, {}}};
    if (!token.empty()) devices.push_back({"restore_token", 's', 0, token});
    if (!ask(remote, "SelectDevices", devices, mine)) return false;
    uint32_t cursors = property(cast, "AvailableCursorModes");
    if (!(cursors & 4)) return fprintf(stderr, "This desktop can't send the pointer apart from the picture\n"), false;
    if (!ask(cast, "SelectSources", {{"types", 'u', 1, {}}, {"multiple", 'b', 0, {}}, {"cursor_mode", 'u', 4, {}}}, mine)) return false;
    if (token.empty()) fprintf(stderr, "Waiting for a yes at the computer: its desktop asks whether to share the screen\n");
    token.clear();
    uint32_t allowed = 0;
    bool started = ask(remote, "Start", {}, [&](sd_bus_message *m) { sd_bus_message_append(m, "os", session.c_str(), ""); }, [&](const char *key, sd_bus_message *m) {
      std::string_view k = key;
      if (k == "devices") sd_bus_message_read(m, "u", &allowed);
      else if (k == "restore_token") text(token)(m);
      else if (k == "streams") streams(m);
    }, 300);
    if (!started || !node) return false;
    if (allowed != (allowed | 3)) fprintf(stderr, "The desktop lets Laminar show the screen, but not use %s\n", allowed & 1 ? "the mouse" : allowed & 2 ? "the keyboard" : "mouse and keyboard");
    // It is good for one time, and each time gives the next.
    asks = true;
    mkdir((std::string(getenv("HOME")) + "/.laminar").c_str(), 0700);
    if (int fd = ::open(kept().c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600); fd >= 0) {
      if (asks = token.empty() || write(fd, token.data(), token.size()) != ssize_t(token.size()); asks && !token.empty()) fprintf(stderr, "The desktop will ask again next time: %s can't be written\n", kept().c_str());
      close(fd);
    }
    return true;
  }
  void streams(sd_bus_message *m) {
    if (sd_bus_message_enter_container(m, 'a', "(ua{sv})") < 0) return;
    if (sd_bus_message_enter_container(m, 'r', "ua{sv}") > 0) {
      sd_bus_message_read(m, "u", &node);
      sd_bus_message_enter_container(m, 'a', "{sv}");
      while (sd_bus_message_enter_container(m, 'e', "sv") > 0) {
        const char *key, *type;
        sd_bus_message_read(m, "s", &key);
        sd_bus_message_peek_type(m, nullptr, &type);
        std::string_view k = key, t = type;
        sd_bus_message_enter_container(m, 'v', type);
        if (k == "size" && t == "(ii)") sd_bus_message_read(m, "(ii)", &width, &height);
        else if (k == "id" && t == "s") { const char *s; if (sd_bus_message_read(m, "s", &s) >= 0) id = s; }
        else sd_bus_message_skip(m, nullptr);
        sd_bus_message_exit_container(m), sd_bus_message_exit_container(m);
      }
      sd_bus_message_exit_container(m), sd_bus_message_exit_container(m);
    }
    while (sd_bus_message_at_end(m, false) == 0) if (sd_bus_message_skip(m, nullptr) < 0) break;
    sd_bus_message_exit_container(m);
  }
  // PipeWire with nothing in it but this stream. The caller's to close.
  int pictures() {
    sd_bus_message *reply = nullptr;
    int fd = -1, r = sd_bus_call_method(bus, name, path, cast, "OpenPipeWireRemote", nullptr, &reply, "oa{sv}", session.c_str(), 0);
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
    if (sd_bus_message_new_method_call(bus, &m, name, path, remote, method) < 0) return nullptr;
    sd_bus_message_append(m, "o", session.c_str());
    return m;
  }
  void add(Call i) {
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
  void place(double x, double y) override { portal.add({Portal::Place, x * width / w, y * height / h, nullptr}); }
  void step(double dx, double dy) override { portal.add({Portal::Step, dx * width / w, dy * height / h, nullptr}); }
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
