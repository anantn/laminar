// One authenticated session at a time on a private Xvfb display.
#include "note.h"
#include <algorithm>
#include <poll.h>
#include <string>
#include <string_view>
#include <array>
#include <condition_variable>
#include <fstream>
#include <mutex>
#include <thread>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <vector>
#include <sys/shm.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/XKBlib.h>
#include <X11/extensions/XShm.h>
#include <X11/extensions/Xfixes.h>
#include <csignal>
#include "vault.h"
#include "reach.h"
#include "status.h"

static volatile sig_atomic_t stopping = 0, serving = 0;
static int ending = -1; // from when the screen may have a viewer's size: what is written here gives it back and ends
// When a session last showed it isn't stuck, 0 between sessions.
static std::atomic<std::chrono::steady_clock::duration> alive{};
static void beat() { alive = std::chrono::steady_clock::now().time_since_epoch(); }
// --lan: also the home network (reach.h).
static bool lanToo = false;
// --page PORT: the web client's page for browsers, on Tailscale; 0: its usual port.
static int page = -1;
// As on every host, control and sound are on; --view-only and --no-audio turn them off.
static bool viewOnly = false, noAudio = false;
// --beside MONITOR: started by another host of this screen, for one more of its monitors
// in the same viewer. It changes nothing on the desktop and keeps nothing on file: size,
// scale, clipboard, sound, files and pairing stay with the first one.
static const char *beside = nullptr;
#include "video.h"
#include "../windows/again.h"
#include "capture.h"
#include "input.h"
#include "session.h"
#include "cursor.h"
#include "density.h"
#include "windows.h"
#include "steam.h"
#include "apps.h"
#include "display.h"
#include "screens.h"
#include "size.h"
#include "renew.h"

static void resize(Display *d, const std::string &output, unsigned w, unsigned h, unsigned hz, bool back = false) {
  if (system(resizing(output, w, h, hz, back).c_str())) fprintf(stderr, "Could not switch to %ux%u\n", w, h);
  XSync(d, False);
}
// What viewers call this computer: LAMINAR_NAME, for one whose own name says
// little, such as a container's.
static std::string computerName() {
  if (auto chosen = getenv("LAMINAR_NAME"); chosen && *chosen) return chosen;
  char name[64] = "";
  gethostname(name, sizeof name - 1);
  return name;
}
static void rootSize(Display *d, unsigned &w, unsigned &h) {
  Window root;
  int x, y;
  unsigned border, depth;
  XGetGeometry(d, DefaultRootWindow(d), &root, &x, &y, &w, &h, &border, &depth);
}

// NVIDIA's driver shows pictures from two buffers in turn ("flipping"), and X
// lets us read only one of them. Every second picture would stay unseen, and
// often the last one before a pause. With flipping off all arrive in that one.
static bool flips() { return !system("[ \"$(timeout 2 nvidia-settings -tq AllowFlipping 2>/dev/null)\" = 1 ]"); }
static bool flip(bool on) {
  if (!system(on ? "timeout 2 nvidia-settings -a AllowFlipping=1 >/dev/null 2>&1" : "timeout 2 nvidia-settings -a AllowFlipping=0 >/dev/null 2>&1")) return true;
  fprintf(stderr, "Could not switch page flipping\n");
  return false;
}

// The computer's own screen size, scale and flipping while a viewer is here. They are
// kept on file, so that a crash or a restart doesn't make the viewer's the
// computer's own.
struct Home : Return {
  Display *d;
  std::string file;
  unsigned w = 0, h = 0; // 0 while the screen has its own size
  Density density{d};
  Windows windows{d};
  OneApp *app; // null for a host that takes no input
  SteamWindow steam{d};
  std::chrono::steady_clock::time_point follow{}; // when programs and the window manager have followed a change
  bool pending = false, late = false; // something waits for that; the windows do
  bool flipped = false;  // flipping was on, and is off for a viewer
  bool flipping = false; // the driver flips, asked before a viewer waits
  std::string monitors;  // while a viewer's size stands in for the computer's own: those from before
  Outputs outputs;
  Afterwards guard;
  Monitors::Mode own;    // and what the monitor showed, with its rate
  bool stuck = false;    // the screen refused that: tried again later, and until then it is as it is
  Monitors::Mode refused; // what it showed instead. If it no longer does, somebody set it by hand, and that stays
  std::mutex mutex;

  Home(Display *display, std::string path, OneApp *one) : d(display), file(std::move(path)), app(one) {
    if (beside) return;
    std::ifstream(file) >> w >> h >> flipped >> own.output >> own.mode >> own.rate >> refused.mode >> refused.rate;
    stuck = !refused.mode.empty();
    back();
  }
  int displays(const Outputs &before) {
    int code, event, error;
    if (!before.real) return before.choices(false, {});
    // A RandR monitor without an output can leave a desktop blank even
    // though X reports the right size. Ask the running window manager.
    auto wm = windows.list(windows.root, windows.atom("_NET_SUPPORTING_WM_CHECK"), XA_WINDOW);
    std::string manager;
    if (wm.empty()) {
      XWindowAttributes root{};
      if (!XGetWindowAttributes(d, windows.root, &root) || (root.all_event_masks & SubstructureRedirectMask)) return 2;
    } else {
      XTextProperty name{};
      if (!XGetTextProperty(d, wm.front(), &name, windows.atom("_NET_WM_NAME"))) return 2;
      if (name.value) manager.assign(reinterpret_cast<char *>(name.value), name.nitems);
      XFree(name.value);
      if (manager.empty()) return 2;
    }
    return before.choices(XQueryExtension(d, "NV-GLX", &code, &event, &error), manager);
  }
  int choices() {
    if (beside) return 2;
    if (guard.pid <= 0) outputs = Outputs::now();
    // While take() owes the monitor its old size, keep using that way back.
    // An Exclusive display can hide every output from Monitors::mode().
    int offered = w ? 2 : displays(outputs);
    if (offered != 2 || guard.pid > 0) return offered;
    return outputs.existing(Monitors::mode().shown);
  }
  int choices(unsigned &width, unsigned &height) {
    std::lock_guard lock(mutex);
    if (guard.pid > 0) width = outputs.w, height = outputs.h;
    else if (held()) width = w, height = h;
    else rootSize(d, width, height);
    // Of several, the main one is what a viewer gets that asks for this computer's screen.
    unsigned mw, mh;
    if (sscanf(held() ? monitors.c_str() : Monitors::text(Monitors::now()).c_str(), "%*[^\t]\t%*[^\t]\t%*d\t%*d\t%u\t%u", &mw, &mh) == 2) width = mw, height = mh;
    flipping = !beside && !flipped && flips();
    return choices();
  }
  size_t tell(char *out, size_t size) {
    std::lock_guard lock(mutex);
    auto text = held() ? monitors : Monitors::text(Monitors::now());
    auto n = std::min(size, text.size());
    memcpy(out, text.data(), n);
    return n;
  }
  bool held() const { return guard.pid > 0 || (w && !stuck); }
  bool save() {
    auto next = file + ".new"; // the note is whole or the one from before
    return std::ofstream(next) << w << " " << h << " " << flipped << " " << own.output << " " << own.mode << " " << own.rate << " " << refused.mode << " " << refused.rate << std::endl &&
           !rename(next.c_str(), file.c_str());
  }
  // At the start of a session. Without the file a crash would leave flipping off.
  void still() {
    std::lock_guard lock(mutex);
    if (flipped || !flipping) return;
    flipped = true;
    if (!save() || !flip(false)) flipped = false;
  }
  // At the viewer's scale: 2 for a dense display, else 1.
  void draw(int scale, bool resized) {
    std::lock_guard lock(mutex);
    if (!resized) noteWindows();
    bool changed = density.set(scale);
    if (changed) note("Desktop at %d%%\n", scale * 100);
    if (app) steam.scale(density.ratio(), place);
    if (changed || resized) windows.refill();
    if (!changed && !resized) return;
    late |= changed;
    if (!late) windows.fit(false, density.ratio());
    followed(true);
  }
  static constexpr std::chrono::milliseconds SCALED{700};
  void followed(bool wait) { pending = wait, follow = std::chrono::steady_clock::now() + SCALED; }
  void settle() {
    std::lock_guard lock(mutex);
    if (!pending || std::chrono::steady_clock::now() < follow) return;
    if (late) windows.fit(false, density.ratio()), followed(true);
    else windows.confirm(), windows.clickable(), pending = false;
    late = false;
  }
  void noteWindows() { windows.note(held() || density.changed(), density.ratio(), pending || std::chrono::steady_clock::now() < follow); }
  void byHand() {
    if (!stuck) return;
    // No answer, or no monitor on, says nothing about that.
    if (auto now = Monitors::mode(); now.shown && !refused.mode.empty() && (now.output != own.output || now.mode != refused.mode || now.rate != refused.rate)) w = h = 0, own = {};
    stuck = false, refused = {};
    if (w) save();
  }
  // A monitor may have come or gone while live_open waited. Read the way
  // back just before the change, and never change anything outside the guard.
  bool give(const Settings &s, unsigned hz, bool &resized) {
    std::lock_guard lock(mutex);
    bool only = s.phone_session == 2;
    unsigned width = s.width, height = s.height;
    unsigned nowW, nowH;
    rootSize(d, nowW, nowH);
    bool returning = guard.pid > 0;
    if (returning) {
      if (place.part != only && nowW == width + place.x && nowH == height + place.below) return true;
      noteWindows();
      if (place.part || !only) {
        if (!restore()) return false;
        rootSize(d, nowW, nowH);
      }
    }
    place = {};
    if (!(choices() & (only ? 4 : 1))) return false;
    if (!outputs.real) {
      if (nowW != width || nowH != height) take(width, height, hz), resized = true;
      return true;
    }
    if (!returning) noteWindows();
    if (guard.pid <= 0) {
      if (w || outputs.w != nowW || outputs.h != nowH) return false;
      monitors = Monitors::text(Monitors::now());
      if (monitors.empty()) return false;
    }
    if (!outputs.give(guard, only, width, height)) return false;
    int x = only ? 0 : int(outputs.w);
    unsigned bottom = only ? height : std::max(outputs.h, height);
    for (int i = 0; i < 40; ++i) {
      auto all = Monitors::read(Monitors::run("timeout 2 xrandr --current --listactivemonitors"), "");
      rootSize(d, nowW, nowH);
      if (nowW == width + x && nowH == bottom && (!only || all.size() == 1) &&
          std::any_of(all.begin(), all.end(), [&](auto &m) { return m.id == "Laminar" && m.x == x && !m.y && m.w == width && m.h == height; })) {
        if (!only) {
          // NVIDIA keeps the pointer on a monitor. Check other drivers too.
          Window root, child;
          int px, py, wx, wy;
          unsigned mask;
          XWarpPointer(d, None, DefaultRootWindow(d), 0, 0, 0, 0, x + width / 2, height / 2);
          if (!XQueryPointer(d, DefaultRootWindow(d), &root, &child, &px, &py, &wx, &wy, &mask) || px < x) return false;
          place = {x, 0, int(bottom - height), true};
        }
        resized = true;
        return true;
      }
      usleep(20000);
    }
    return false;
  }
  // The X screen itself takes the viewer's size.
  void take(unsigned width, unsigned height, unsigned hz) {
    noteWindows();
    byHand();
    if (!w || monitors.empty()) monitors = Monitors::text(Monitors::now());
    if (!w) {
      own = Monitors::mode();
      rootSize(d, w, h);
      if (!save()) { // a crash would leave the viewer's size here for good
        fprintf(stderr, "Can't write %s, so the screen keeps its size\n", file.c_str());
        w = h = 0, own = {};
        return;
      }
    }
    resize(d, own.output, width, height, hz);
  }
  bool restore() {
    if (guard.pid > 0) {
      bool ok = guard.now();
      auto now = Outputs::now();
      if (ok && now.frame == outputs.frame && now.set == outputs.set) return true;
      fprintf(stderr, "Could not restore the monitors\n");
      return false;
    }
    auto done = [&] {
      unsigned nowW, nowH;
      XSync(d, False);
      rootSize(d, nowW, nowH);
      return nowW == w && nowH == h;
    };
    if (!own.rate.empty()) {
      auto to = " --output '" + own.output + "' --mode '" + own.mode + "' --rate " + own.rate;
      if (system(("xrandr --current" + to + " 2>/dev/null || xrandr --current --dpi 96" + to).c_str())) fprintf(stderr, "Could not switch to %s at %s Hz\n", own.mode.c_str(), own.rate.c_str());
    }
    if (!done()) resize(d, own.output, w, h, 60, true);
    if (own.rate.empty()) return done();
    auto now = Monitors::mode();
    if (now.rate != own.rate) fprintf(stderr, "The monitor is at %s Hz, not %s as before\n", now.rate.c_str(), own.rate.c_str());
    return done() && now.mode == own.mode && now.rate == own.rate;
  }
  void back() {
    std::lock_guard lock(mutex);
    backNow();
  }
  // For a host that is told to end while no session runs. Nothing may change the screen after this.
  [[noreturn]] void end() {
    std::lock_guard lock(mutex);
    backNow();
    _exit(0);
  }
  void backNow() {
    if (beside) return;
    // First, so that its own place and size count below.
    if (app && app->back()) std::this_thread::sleep_for(SCALED / 2);
    unsigned nowW, nowH;
    rootSize(d, nowW, nowH);
    noteWindows();
    pending = late = false;
    byHand();
    bool scaled = density.back(), changed = scaled;
    // A later viewer can have had this very size, at another rate.
    auto other = [&] {
      auto now = Monitors::mode();
      return now.mode != own.mode || now.rate != own.rate;
    };
    if (guard.pid > 0) changed = true, restore();
    else if (w && (nowW != w || nowH != h || (!own.rate.empty() && other()))) {
      changed = true;
      if ((stuck = !restore()) && !own.rate.empty()) refused = Monitors::mode();
      fprintf(stderr, stuck ? "The screen doesn't go back to %ux%u, trying again later\n" : "Screen back to %ux%u\n", w, h);
    } else stuck = false;
    if (!stuck) w = h = 0, own = {};
    if (changed) windows.refill();
    if (scaled) {
      std::this_thread::sleep_for(SCALED);
      windows.fit(true, 1);
      // GTK can move a window by its frame while it changes the size itself.
      std::this_thread::sleep_for(SCALED / 2);
    }
    if (changed) windows.fit(true, 1), followed(false);
    if (flipped && flip(true)) flipped = false, flipping = true;
    if (flipped || stuck) save(); // tried again after the next session or start
    else remove(file.c_str());
    if (app) steam.scale(1);
    if (changed) std::this_thread::sleep_for(SCALED / 2), windows.clickable();
  }
};

struct Host : Session<Host> {
  Host(Display *display, Home &own, Live *l) : Session(l), d(display), home(own) {}
  Display *d;
  Home &home;
  Input input{d};
  Pointer cursor;
  Capture capture;
  unsigned rootW = 0, rootH = 0; // the screen's size at the session's start
  // --remove-viewer runs as its own process: pick up its change before the
  // next session, and while serving, so a removed viewer cannot take over.
  const Vault *vault = nullptr;
  Settings *settings = nullptr;
  timespec pairingsSeen{};
  bool pairingsChanged() {
    struct stat st{};
    if (!vault || stat(vault->file.c_str(), &st)) return false;
    bool c = st.st_mtim.tv_sec != pairingsSeen.tv_sec || st.st_mtim.tv_nsec != pairingsSeen.tv_nsec;
    pairingsSeen = st.st_mtim;
    return c;
  }
  void reloadPairings() {
    if (beside || !pairingsChanged()) return;
    try {
      vault->load(*settings);
      live_pairings(live, settings);
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unchanged: %s\n", e.what());
    }
  }
  ~Host() { settle(); }

  int service(uint64_t now) {
    input.release(now * 1e-9);
    return poll(capture, now, !noAudio);
  }
  void check() {
    beat();
    home.settle();
    reloadPairings();
    // The next session takes the new size. The viewer dials again at once.
    unsigned nowW, nowH;
    rootSize(d, nowW, nowH);
    if (nowW != rootW || nowH != rootH) fprintf(stderr, "The screen changed to %ux%u\n", nowW, nowH), failed = true;
  }
  bool saveRateOnFile(Live *l, Settings &s) {
    try {
      Settings onFile = s;
      onFile.length = 0;
      vault->load(onFile);
      if (!onFile.length) return false;
      s = onFile;
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unreadable, rate not saved: %s\n", e.what());
      return false;
    }
    return live_save_rate(l, &s) == 1;
  }
  // `laminar --pair 1234` reaches this host here. Only this user can.
  static inline const Vault *file = nullptr;
  static void share(Live *l, const Vault &vault) {
    file = &vault;
    if (static bool started = false; std::exchange(started, true)) return;
    auto server = live_share_serve(nullptr, nullptr, [](void *, const char *) {});
    if (!server) return void(fprintf(stderr, "--pair can't reach this host: another one of yours has the link\n"));
    live_share_follow(server, l);
    live_share_publish(server, R"({"state":"ready"})");
  }
  // The new devices that show a code, as JSON. The name is all it takes from it.
  static void asked(std::string_view all) {
    static std::string last;
    std::string names;
    constexpr std::string_view key = "\"name\":\"";
    for (size_t at = 0; (at = all.find(key, at)) != all.npos;) {
      auto end = all.find('"', at += key.size());
      if (end == all.npos) break;
      names += (names.empty() ? "" : ", ") + std::string(all.substr(at, end - at));
    }
    if (names.size() && names != last)
      fprintf(stderr, "%s shows a 4-digit code. To let it in: laminar --pair CODE\n", names.c_str());
    last = names;
  }
  // A paired device lets a new one in: onto the list on file, and only then yes.
  static int letIn(const char *added) {
    if (viewOnly || !file) return 0;
    try {
      Settings onFile{};
      file->load(onFile);
      if (live_add_viewer(&onFile, added) != 1) return 0;
      file->save(onFile);
      return 1;
    } catch (const std::exception &e) {
      fprintf(stderr, "A new device wasn't saved: %s\n", e.what());
      return -1;
    }
  }
  int run(const char *addr, const Vault &vault, Settings &s, bool ownCode, bool av1) {
    int choices = home.choices(s.width, s.height);
    s.scale = s.mirror = 1;
    // Offer the viewer's own size, a phone's with twice the pixels. If the screen has
    // just refused that, a phone's without them (1), then this computer's own (2).
    static int refused = 0;
    const int step = std::exchange(refused, 0);
    // A refused mode affects this retry, not the single monitor's choices.
    if (step == 2 && choices != 3) choices = 2;
    s.phone_session = choices != 2 && step < 2;
    live_desktop_scale(live, choices == 2 || step ? 1 : 2);
    if (DefaultDepth(d, 0) != 24) return 1;
    // Session reports (rate cuts, frames) go next to the pairing vault, as on the other hosts.
    if (live_reports(live, (std::string(getenv("HOME")) + "/.laminar").c_str()) < 1) return 1;
    note("Encoder: %s\n", Video::said.c_str());
    Adapter adapter{};
    adapter.inject = [](void *p, Action a) {
      auto host = static_cast<Host *>(p);
      if (!host->input.inject(a)) return false;
      // Echo applied motion at once, acknowledging it, as the other hosts do.
      if (a.kind == 1 || a.kind == 8) host->cursor.echo(host->d, host->live, host->input.w, host->input.h);
      return true;
    };
    adapter.cursor = [](void *p, bool position) {
      auto host = static_cast<Host *>(p);
      host->cursor.warped = host->input.warping(std::chrono::steady_clock::now());
      host->cursor.report(host->d, host->live, host->input.w, host->input.h, position);
      host->input.locked = host->cursor.locked;
    };
    if (viewOnly) adapter.inject = nullptr;
    attach(adapter, beside);
    auto l = live;
    if (!viewOnly && !beside && live_clipboard(l, DisplayString(d)) < 0) fprintf(stderr, "No clipboard\n");
    if (!beside) live_recognizer(l, nullptr);
    live_set_computer(l, computerName().c_str());
    live_screens(l, choices);
    if (lanToo) live_listen_lan(l, 1, nullptr);
    // Once: it follows this host for as long as it runs.
    if (page >= 0 && page < 65536) live_page(l, uint16_t(std::exchange(page, -1)));
    if (!beside) share(l, vault);
    // Only for tests: whoever reads the log has it.
    if (ownCode) live_show_code(l);
    live_pairing(
        l,
        [](int event, const char *text, unsigned) {
          if (!event) return 1;
          if (beside) return 0;
          if (event == 5) return asked(text), 1;
          if (event == 6) return letIn(text);
          if (event == 1) fprintf(stderr, "Pair %s\n", text);
          if (event == 3) say(State::Ready, "Pairing", "too many attempts, locked for 30 s");
          return int(event != 2);
        },
        1);
    this->vault = &vault;
    settings = &s;
    pairingsChanged();
    if (!beside) vault.load(s);
    if (static bool found = false; lanToo && !std::exchange(found, true)) live_announce(l, &s);
    const Settings before = s;
    while (live_open(l, addr, "", "", "", &s) < 0)
      if (!live_listening(l)) return 1;
    // From here on SIGTERM ends the session, which leaves everything as it was.
    struct Serving {
      Serving() { serving = 1; }
      ~Serving() { serving = 0; }
    } on;
    beat();
    // live_open waited with its own copy of the list. Take removals saved
    // meanwhile (--remove-viewer) before serving or saving: a removed viewer
    // never connects, and a new pairing adds only itself to what is on file.
    // A file that can't be read or a check that fails refuses this session:
    // never carry on with the list from before the wait.
    if (!beside) try {
      Settings onFile = before;
      onFile.length = 0;
      vault.load(onFile);
      if (live_settle_pairings(l, &s, &onFile) < 1) throw std::runtime_error("settle failed");
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unreadable after the wait, session refused: %s\n", e.what());
      live_close(l);
      return 2;
    }
    if (live_pairings(l, &s) < 1) {
      fprintf(stderr, "Refused a viewer removed while waiting\n");
      live_close(l);
      return 2;
    }
    if (!beside && live_new_pairing(l)) vault.save(s);
    auto hz = live_game(l, -1);
    // Muting a Pulse sink also silences its monitor, which is what we stream.
    // A headless host plays into a null sink, so its speakers are already silent.
    if (!live_speakers(l, -1) &&
        system("m=$(pactl get-default-sink) && pactl list short modules | grep -q \"null-sink.*sink_name=$m\""))
      fprintf(stderr, "Host speakers stay on: muting them would also mute the stream\n");
    home.stay();
    // This computer's own screen: as it is without a viewer, in size, scale and windows.
    const bool own = !s.phone_session;
    if (own) home.back(), place = {};
    beat();
    home.keep(KEEP_MS); // for a session that doesn't get as far as its end
    home.still();
    beat();
    unsigned w, h;
    rootSize(d, w, h);
    if (own) {
      char wanted[256] = "";
      if (beside) snprintf(wanted, sizeof wanted, "%s", beside);
      else live_showing(l, wanted);
      auto all = Monitors::now();
      auto m = std::find_if(all.begin(), all.end(), [&](auto &o) { return o.id == wanted; });
      if (beside && m == all.end()) {
        fprintf(stderr, "Monitor %s is gone\n", beside);
        live_end(l, 2);
        live_close(l);
        stopping = 1;
        return 1;
      }
      if (m == all.end()) m = all.begin();
      if (m != all.end()) {
        place = {m->x, m->y, int(h) - m->y - int(m->h), m->w != w || m->h != h};
        w = m->w, h = m->h;
      }
    }
    bool resized = false;
    bool given = own || home.give(s, hz == 120 ? 120 : 60, resized);
    if (!own && given) {
      beat();
      rootSize(d, w, h);
      w -= place.x, h -= place.below;
      note("Screen %ux%u for viewer %ux%u\n", w, h, s.width, s.height);
      // Modes come in steps of 8 pixels; send the viewer's exact size from the top left.
      if (w >= s.width && h >= s.height && w - s.width < 8 && h - s.height < 8) w = s.width, h = s.height;
    }
    if (!given || w != s.width || h != s.height) {
      if (!given) home.keep(0);
      // The size is agreed on for the whole session. End this one once the viewer
      // surely hears it: it dials again at once and gets the screen as it is.
      fprintf(stderr, "The screen keeps its own size, %ux%u\n", w, h);
      if (!own) refused = !step && s.scale >= 2 && live_desktop_scale(l, -1) == 1 ? 1 : 2;
      input.w = w, input.h = h;
      auto alive = [](void *) { return beat(), true; };
      live_host_run(l, this, alive, alive, [](void *, uint64_t, uint64_t ran) { return ran > 300'000'000 ? -1 : 500; });
      live_end(l, 4);
      live_close(l);
      return 0;
    }
    if (s.phone_session) home.draw(s.scale >= 2 ? 2 : 1, resized);
    if (home.app) home.app->screen(place.x, w, h);
    rootSize(d, rootW, rootH);
    input.w = w;
    input.h = h;
    const bool hands = !beside && !viewOnly; // else the keys and the mouse are only the person's at the computer
    if (hands) input.clear();
    // The viewer's OS already accelerated, so relative look stays 1:1; the desktop's own speed comes back after.
    struct Accel {
      Display *d;
      int n = 1, m = 1, t = 1;
      ~Accel() { if (d) XChangePointerControl(d, True, True, n, m, t), XFlush(d); }
    } accel{hands ? d : nullptr};
    if (hands) {
      XGetPointerControl(d, &accel.n, &accel.m, &accel.t);
      XChangePointerControl(d, True, True, 1, 1, 1);
    }
    if (!video.setup(w, h) || !capture.prepare(d, w, h)) {
      home.keep(0);
      live_close(l);
      return 1;
    }
    live_surface(l, this, av1, &w, &h);
    capture.start(hz == 120 ? 120 : 60);
    say(State::Streaming, "viewer", std::to_string(w) + "×" + std::to_string(h) + " · " + std::to_string(hz == 120 ? 120 : 60) + " Hz");
    auto yes = [](void *) { return true; };
    beat();
    live_host_run(l, this, yes, yes,
                  [](void *p, uint64_t t, uint64_t) { return static_cast<Host *>(p)->service(t); });
    // SIGTERM (an install or restart) or a new screen size: the viewer dials again at once.
    // A further monitor ends with the first one.
    if (stopping || failed) live_end(l, beside && stopping ? 2 : 4);
    // A lost viewer is waited for KEEP_MS from its last sign of life, not from
    // when the session noticed.
    home.left(l);
    live_close(l);
    source.end();
    // Save the rate onto the list as it is on file now: our copy may still
    // hold a viewer removed during the session.
    if (!beside && saveRateOnFile(l, s)) vault.save(s);
    if (failed) say(State::Lost, "viewer", "capture or encoder stopped; ready again in 1 s");
    else say(State::Ready, "viewer", "session ended");
    return failed || !video.image;
  }
};

int main(int argc, char **argv) try {
  if (int done = live_recognize(); done >= 0) return done;
  // SIGTERM ends the session cleanly, so the desktop gets its settings back.
  signal(SIGPIPE, SIG_IGN); // Pulse can restart under the microphone's FIFO
  for (int sig : {SIGTERM, SIGINT}) signal(sig, [](int) {
    stopping = 1;
    if (ending < 0) _exit(0);
    if (!serving && write(ending, "", 1) < 0) _exit(1);
  });
  if (argc == 2 && !strcmp(argv[1], "--ask-nvidia")) return alarm(20), !Video::can(); // again.h
  if (argc == 2 && !strcmp(argv[1], "--restore-windows")) {
    alarm(5);
    auto d = XOpenDisplay(nullptr);
    if (!d) return 1;
    XSetErrorHandler([](Display *, XErrorEvent *) { return 0; }); // a window may have closed
    Windows{d}.fit(true, 1);
    XCloseDisplay(d);
    return 0;
  }
  // The code that a new device shows, typed over SSH or in a session.
  if (argc > 2 && !strcmp(argv[1], "--pair"))
    return live_share_type_code(argv[2], argc > 3 ? uint32_t(atoi(argv[3])) : 0) == 1 ? 0 : 1;
  bool once = false, list = false, own = false, automatic = false;
  const char *remove = nullptr;
  const bool given = argc > 2 && argv[2][0] != '-'; // an address, which --lan can do without
  for (int i = given ? 3 : 2; i < argc; ++i) {
    std::string_view a = argv[i];
    if (a == "--pair") own = true; // with --pair-auto, for tests: one code of its own, in the log
    else if (a == "--once") once = true;
    else if (a == "--lan") lanToo = true;
    else if (a == "--page" && i + 1 < argc) page = atoi(argv[++i]);
    else if (a == "--pair-auto") automatic = true;
    else if (a == "--view-only") viewOnly = true;
    else if (a == "--no-audio") noAudio = true;
    else if (a == "--beside" && i + 1 < argc) beside = argv[++i];
    else if (a == "--list-viewers") list = true;
    else if (a == "--remove-viewer" && i + 1 < argc) remove = argv[++i];
    else throw std::runtime_error("Unknown or incomplete host option");
  }
  if (argc < 2 || argv[1][0] != ':' || !(given || lanToo)) {
    fprintf(stderr, "usage: laminar :display (--lan | IP[:PORT] [--lan]) [--once] [--page PORT] [--view-only] [--no-audio] [--list-viewers | --remove-viewer ID]\n"
                    "       --lan shares on your home network, IP on this computer (127.0.0.1) or its Tailscale address\n"
                    "       laminar --pair CODE [NUMBER]   the 4 digits that a new device shows\n");
    return 1;
  }
  const std::string addr = Reach::address(given ? argv[2] : "", lanToo, beside);
  if (!XInitThreads()) return 1;
  // Xlib's own handler calls exit(), where NVIDIA's library waits forever for a
  // thread of its own. The port then stays taken and nothing restarts us.
  static auto gone = [](Display *) -> int {
    fprintf(stderr, "The X server is gone\n");
    _exit(1);
  };
  XSetIOErrorHandler(gone);
  // The same for a failed request, such as a picture of a screen that has just
  // become smaller. Whoever asked sees that it failed.
  XSetErrorHandler([](Display *, XErrorEvent *e) {
    fprintf(stderr, "X error %d in request %d.%d\n", e->error_code, e->request_code, e->minor_code);
    return 0;
  });
  std::thread([] {
    for (;; sleep(1)) {
      auto last = alive.load();
      if (last.count() && std::chrono::steady_clock::now().time_since_epoch() - last > std::chrono::seconds(10)) {
        fprintf(stderr, "The session hangs, starting again\n");
        _exit(1);
      }
    }
  }).detach();
  Vault vault(argv[1], addr);
  Settings settings{};
  if (!beside) vault.load(settings);
  if (list || remove) {
    if (remove) {
      if (live_remove_viewer(&settings, remove) != 1) return 1;
      vault.save(settings);
    }
    char names[2048];
    if (live_viewers(&settings, names) != 1) return 1;
    fputs(names, stdout);
    return 0;
  }
  const bool plain = getenv("LAMINAR_NO_HARDWARE"); // the processor encodes, although there is a card
  int av1 = plain ? -1 : Video::av1();
  std::string why;
  const auto says = plain || av1 >= 0 ? Encoder::Unsure : Video::ask(why);
  // Just after the start this counts for nothing: the host ends, for its supervisor.
  if (says == Encoder::Refuses && Video::booting()) throw std::runtime_error("The NVIDIA card doesn't encode yet");
  if (av1 < 0) try {
    av1 = 0, cuda = nullptr; // every session goes to VA-API
    if (plain) throw std::runtime_error("LAMINAR_NO_HARDWARE is set");
    Vaapi(256, 256);
  } catch (const std::exception &e) {
    fprintf(stderr, "%s\n", e.what());
    if (auto why = Video::card(says); !plain && !why.empty())
      throw std::runtime_error("No encoder is ready: " + why + ". LAMINAR_NO_HARDWARE=1 lets the processor encode instead");
    if (!plain) try {
      Video::chip();
      Video::h264 = true;
    } catch (const std::exception &e) { fprintf(stderr, "%s\n", e.what()); }
    if (!Video::h264) OpenH264(256, 256), Video::processor = true; // or the host ends with what to install
    live_processor();
  }
  Video::said = (cuda ? "NVENC" : Video::h264 ? "VA-API, H.264" : Video::processor ? "the processor" : "VA-API") + (why.empty() ? why : "; " + why);
  if (says == Encoder::Refuses)
    askLater([] { return !serving; }, [] {
      fprintf(stderr, "The NVIDIA card encodes now, starting again\n");
      _exit(1);
    });
  setenv("DISPLAY", argv[1], 1); // for xrandr and nvidia-settings
  auto d = XOpenDisplay(argv[1]);
  if (!d) return 1;
  // Between sessions nothing talks to X, so nothing else would notice.
  std::thread([d, fd = ConnectionNumber(d)] {
    pollfd hangup{fd, 0, 0};
    while (poll(&hangup, 1, -1) < 0) {}
    gone(d);
  }).detach();
  int event, error, major, minor;
  if (!XTestQueryExtension(d, &event, &error, &major, &minor) ||
      !XFixesQueryExtension(d, &event, &error) || !XShmQueryExtension(d)) {
    fprintf(stderr, "XTest, XFixes and MIT-SHM required\n");
    XCloseDisplay(d);
    return 1;
  }
  if (!beside) {
    Reach::wait(addr);
    say(State::Ready, "Sharing " + computerName(), "listening on " + addr + (lanToo ? " and your home network" : ""));
    if (!viewOnly) Input{d}.clear(); // keys a killed session left down
  }
  // A connection of its own: core calls from other threads, and waits there.
  static OneApp *app = nullptr;
  if (auto own = viewOnly || beside ? nullptr : XOpenDisplay(argv[1])) {
    app = new OneApp(own);
    Programs::share(app);
  }
  Home home(d, vault.file + ".screen", app);
  static Home *screen = &home;
  int ends[2];
  if (pipe2(ends, O_CLOEXEC)) return 1;
  std::thread([told = ends[0]] {
    char any;
    while (read(told, &any, 1) != 1) {}
    alarm(10); // if the desktop doesn't answer any more
    screen->end();
  }).detach();
  ending = ends[1];
  if (!beside) Renew::watch([] { return serving != 0; });
  live_monitors([](char *out, size_t size) { return screen->tell(out, size); });
  // It keeps listening between two sessions. A viewer whose window changed size
  // dials again within milliseconds, while the last session is still closing.
  std::unique_ptr<Live, decltype(&live_free)> live{live_new(1), live_free};
  std::string again = std::string(argv[1]) + "\n%at\n--beside\n%monitor\n--no-audio" + (viewOnly ? "\n--view-only" : "");
  if (!further(live.get(), settings, vault, beside, again)) return 1;
  int result;
  do {
    result = Host{d, home, live.get()}.run(addr.c_str(), vault, settings, std::exchange(own, false) && automatic, av1);
    // At once if nobody will be here later.
    if (once || stopping) home.back();
    else home.backLater([&] { home.back(); });
    alive = std::chrono::steady_clock::duration::zero();
    if (beside && !live_listening(live.get())) break; // nobody came
    if (result && !once) sleep(1); // e.g. a resize the screen refused; keep serving
  } while (!once && !stopping);
  home.stay();
  home.mutex.lock(); // for good: from here on no other thread uses the screen
  home.backNow();
  XCloseDisplay(d);
  return result;
} catch (const std::exception &e) {
  fprintf(stderr, "%s\n", e.what());
  return 1;
}
