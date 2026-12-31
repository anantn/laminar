// The Wayland host as a program of its own, until the X11 one picks between the two.
// One authenticated session at a time on the person's own desktop.
#include "note.h"
#include <algorithm>
#include <arpa/inet.h>
#include <array>
#include <atomic>
#include <condition_variable>
#include <csignal>
#include <cstring>
#include <fstream>
#include <memory>
#include <mutex>
#include <poll.h>
#include <stdexcept>
#include <string>
#include <string_view>
#include <sys/shm.h>
#include <thread>
#include <vector>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/XKBlib.h>
#include <X11/extensions/XShm.h>
#include "../vault.h"
#include "../reach.h"
#include "../status.h"
#include "../renew.h"
#include "../video.h"
#include "capture.h"
#include "input.h"
#include "pointer.h"
#include "portal.h"
#include "flow.h"
#include "absolute.h"
#include "screens.h"
static int page = -1;
static volatile sig_atomic_t stopping = 0;
#include "../session.h"

// One way to a desktop: its pictures, its pointer and what the viewer's hands do there.
struct Way {
  virtual ~Way() = default;
  virtual bool open(const std::string &want, unsigned most, unsigned &w, unsigned &h) = 0;
  virtual bool prepare() = 0;
  virtual void start(int most) = 0;
  virtual bool turn() = 0; // hears what the desktop has to say. False once it is gone
  virtual void pointer(Live *live, bool place, unsigned w, unsigned h) = 0;
  virtual Capture &screen() = 0;
  virtual Hand &hand() = 0;
};

// Hyprland, Sway and others that let a program of the person's have the screen and the input.
struct Direct : Way {
  Straight hands;
  std::unique_ptr<Arrow> arrow;
  Shown shown;
  // Hyprland 0.57 gives only transparent cursor images. Elsewhere one means
  // that a program hid its pointer, and on Sway a painted one ends the shapes.
  bool separate = true;
  bool open(const std::string &want, unsigned, unsigned &w, unsigned &h) override {
    if (!shown.open(want, w, h) || !hands.open(shown.id)) return false;
    separate = !hands.desk.hyprland;
    arrow = std::make_unique<Arrow>(hands.desk);
    auto o = hands.desk.find(shown.id);
    return o && arrow->open(*o);
  }
  bool prepare() override { return shown.prepare(); }
  void start(int most) override { shown.start(most); }
  bool turn() override {
    auto o = hands.desk.turn(0) ? hands.desk.find(shown.id) : nullptr;
    if (!o || o->it != arrow->output) return false;
    arrow->look();
    return true;
  }
  void pointer(Live *live, bool place, unsigned w, unsigned h) override {
    // Hyprland says it in the desktop's units.
    if (place) Teller::place(live, arrow->here, double(arrow->x) * w / hands.width, double(arrow->y) * h / hands.height, w, h);
    bool fresh = arrow->fresh;
    arrow->report(live, w, h, hands.hold.locked);
    // Once a shape has come, an empty image just means a hidden pointer.
    if (!separate) {
      if (fresh && !arrow->teller.hidden) separate = true, shown.paint = false;
      else if (arrow->here && arrow->teller.hidden && !shown.paint) shown.paint = true;
    }
    arrow->teller.check(live, hands, arrow->here, arrow->x, arrow->y);
  }
  Capture &screen() override { return shown; }
  Hand &hand() override { return hands; }
};

// KDE, GNOME and others that ask the person first.
struct Polite : Way {
  Portal &own, &portal;
  explicit Polite(Screens &home) : own(*home.own), portal(home.extra ? *home.extra : own) {}
  Mapped hands{own};
  Teller teller;
  Flow flow;
  bool open(const std::string &want, unsigned most, unsigned &w, unsigned &h) override {
    bool extra = &own != &portal;
    auto &all = portal.screens;
    auto it = extra ? all.begin() : std::find_if(all.begin(), all.end(), [&](auto &s) { return s.id == want; });
    if (it == all.end()) return fprintf(stderr, "No stream for %s\n", want.c_str()), false;
    portal.node = it->node;
    // Asked for its own connection, KDE's portal can wait for itself for 25 seconds and more.
    if (!flow.open(-1, portal.node, most, w, h)) {
      int fd = portal.pictures();
      if (fd < 0) return fprintf(stderr, "No PipeWire fd\n"), false;
      if (!flow.open(fd, portal.node, most, w, h)) return false;
    }
    hands.width = extra || !it->width ? w : it->width;
    hands.height = extra || !it->height ? h : it->height;
    return true;
  }
  bool prepare() override { return flow.prepare(); }
  void start(int) override {
    if (!beside && !viewOnly) hands.wake();
    flow.start();
  }
  bool turn() override {
    hands.dispatch();
    return own.turn() && (&own == &portal || portal.turn());
  }
  void pointer(Live *live, bool place, unsigned w, unsigned h) override {
    Flow::Pointer now;
    {
      std::lock_guard lock(flow.mutex);
      now.here = flow.arrow.here, now.x = flow.arrow.x, now.y = flow.arrow.y;
      if ((now.fresh = std::exchange(flow.arrow.fresh, false))) now = flow.arrow, now.fresh = true;
    }
    if (place) {
      hands.here = now.here;
      Teller::place(live, now.here, now.x, now.y, w, h);
    }
    if (now.fresh) teller.picture(live, now.here ? std::move(now.bgra) : std::vector<uint32_t>{}, now.here ? now.w : 0, now.here ? now.h : 0, now.hotX, now.hotY, w, h, hands.hold.locked);
    teller.check(live, hands, now.here || hands.kde, double(now.x) * hands.width / w, double(now.y) * hands.height / h);
  }
  Capture &screen() override { return flow; }
  Hand &hand() override { return hands; }
};

// The person at the computer said no. Asked again only when they start the host again
// (package/laminar.service knows this number).
static constexpr int REFUSED = 77;

struct Host : Session<Host> {
  using Session::Session;
  std::unique_ptr<Way> way;
  ~Host() { settle(); }
  Desk *watching = nullptr;
  bool exclusive = false, crowded = false;
  int holder = -1;
  decltype(Desk::Output().geometry()) geometry;
  std::string monitor;
  void check() {
    pollfd p{holder, POLLIN, 0};
    if (holder >= 0 && ::poll(&p, 1, 0) > 0) {
      fprintf(stderr, "The display helper left\n");
      failed = true;
      return;
    }
    if (!watching) return;
    auto o = watching->turn(0) ? watching->find(monitor) : nullptr;
    if (!o || (exclusive ? watching->outputs.size() != 1 : o->geometry() != geometry)) {
      fprintf(stderr, "The monitor changed\n");
      failed = true;
      crowded = exclusive && o;
    }
  }

  int service(uint64_t now) {
    way->hand().release(now * 1e-9);
    if (!way->turn()) return fprintf(stderr, "The desktop ended the sharing\n"), failed = true, -1;
    return poll(way->screen(), now);
  }
  int run(const char *addr, const Vault &vault, const Reach &reach, Settings &s, Screens &home, bool ownCode, int av1) {
    const auto &first = home.all.front();
    int choices = home.choices();
    s.width = first.w, s.height = first.h, s.scale = s.mirror = 1, s.phone_session = choices != 2;
    live_desktop_scale(live, choices != 2 ? 2 : 1);
    if (live_reports(live, (std::string(getenv("HOME")) + "/.laminar").c_str()) < 1) return 1;
    Adapter adapter{};
    adapter.inject = [](void *p, Action a) {
      auto me = static_cast<Host *>(p);
      auto &hand = me->way->hand();
      if (!hand.inject(a)) return false;
      if (!hand.hold.locked && (a.kind == 1 || a.kind == 8)) live_pointer(me->live, hand.x / (hand.w - 1), hand.y / (hand.h - 1));
      return true;
    };
    adapter.cursor = [](void *p, bool place) {
      auto me = static_cast<Host *>(p);
      auto &hand = me->way->hand();
      me->way->pointer(me->live, place, hand.w, hand.h);
    };
    if (viewOnly) adapter.inject = nullptr;
    attach(adapter, beside);
    live_screens(live, choices);
    if (!beside) {
      live_recognizer(live, nullptr);
      reach.listen(live, vault, page);
    }
    if (ownCode) live_show_code(live); // as in the X11 host: for tests
    if (!beside) live_pairing(live, [](int event, const char *text, unsigned) {
      if (!event || event == 4) return 1;
      if (event == 5) return Reach::asked(text, "laminar-wayland");
      if (event == 6) return Reach::letIn(text);
      if (event == 1) fprintf(stderr, "Pair %s\n", text);
      if (event == 3) say(State::Ready, "Pairing", "too many attempts, locked for 30 s");
      return int(event != 2);
    }, 1);
    if (!beside) vault.refresh(s);
    if (!live_listening(live)) Reach::wait(addr);
    say(State::Ready, "Sharing " + first.id, std::string("listening on ") + addr);
    reach.announce(live, s);
    const Settings before = s;
    while (live_open(live, addr, "", "", "", &s) < 0)
      if (!live_listening(live)) return 1;
    Renew::Serving on;
    if (!on.admitted) return live_end(live, 4), live_close(live), 0;
    // As in the X11 host: the list on file counts, not the one from before the wait.
    if (!beside) try {
      auto one = vault.lock();
      Settings onFile = before;
      onFile.length = 0;
      vault.load(onFile);
      if (live_settle_pairings(live, &s, &onFile) < 1) throw std::runtime_error("settle failed");
      if (live_pairings(live, &s) > 0 && live_new_pairing(live)) vault.save(s);
    } catch (const std::exception &e) {
      return fprintf(stderr, "Pairings unreadable after the wait, session refused: %s\n", e.what()), live_close(live), 2;
    }
    if (live_pairings(live, &s) < 1) return live_close(live), 2;
    home.stay();
    home.keep(KEEP_MS);
    char wanted[256]{};
    if (!beside) live_showing(live, wanted);
    std::string id;
    unsigned w = s.width, h = s.height;
    auto retry = [&] {
      home.failed = s.phone_session && !home.waiting();
      if (home.own && !beside) home.reopen = true;
      home.keep(0);
      live_end(live, 4);
      live_close(live);
      return 1;
    };
    int hz = live_game(live, -1) == 120 ? 120 : 60;
    // Until we can restore the monitor, only Exclusive can reuse this display.
    if (s.phone_session != 2 && home.waiting()) return retry();
    if (!s.phone_session) home.back();
    if (home.display.empty() && !home.physical(live)) return retry();
    if (!s.phone_session) {
      id = *wanted ? wanted : home.all.front().id;
      // A fixed PipeWire format need never renegotiate when the output
      // changes. Watch Wayland too, even on an entirely still desktop.
      watching = home.desk.get();
      monitor = id;
      auto o = watching->find(id);
      if (!o || o->pixels() != std::pair{w, h}) return retry();
      geometry = o->geometry();
    } else if (!home.make(s, hz)) return retry();
    if (s.phone_session) id = home.display;
    if (home.direct) way = std::make_unique<Direct>();
    else way = std::make_unique<Polite>(home);
    if (!way->open(id, 120, w, h)) return retry();
    if (w != s.width || h != s.height) {
      fprintf(stderr, "Expected %ux%u, got %ux%u\n", s.width, s.height, w, h);
      return retry();
    }
    auto &hand = way->hand();
    hand.w = w, hand.h = h;
    if (s.phone_session && !home.arrange(home.extra.get(), s, hand)) return retry();
    if (s.phone_session == 2) {
      // Start after the desktop has taken the other monitor away.
      home.desk = std::make_unique<Desk>();
      watching = home.desk.get();
      if (!watching->d) return retry();
      monitor = home.display;
      exclusive = true;
    }
    if (home.direct) holder = home.restore.to;
    if (s.phone_session && !viewOnly && !home.direct && !static_cast<Polite &>(*way).hands.open(*home.extra)) return retry();
    if (!s.phone_session) hand.output(*home.desk->find(id));
    if (!video.setup(w, h) || !way->prepare()) return retry();
    if (home.apps) home.apps->screen(home.display);
    live_surface(live, this, av1, &w, &h);
    way->start(hz);
    if (s.phone_session && !viewOnly) {
      // Mutter can stop at an edge. Hyprland needs a move to focus
      // the window even if the pointer was already in the middle.
      hand.place(w / 2 - 1, h / 2 - 1);
      hand.place(w / 2, h / 2);
      hand.flush();
    }
    say(State::Streaming, "viewer", std::to_string(w) + "×" + std::to_string(h) + " · " + std::to_string(hz) + " Hz");
    auto control = [](void *) { return !viewOnly; };
    // While the core waits for a viewer whose link broke it doesn't call service.
    Reach::streaming(&s);
    auto running = [](void *p) { return !stopping && Reach::running(static_cast<Host *>(p)->live); };
    Renew::state = Renew::Streaming;
    live_host_run(live, this, running, control, [](void *p, uint64_t t, uint64_t) { return static_cast<Host *>(p)->service(t); });
    Reach::streaming(nullptr);
    Renew::state = Renew::Admitted;
    if (stopping || failed) live_end(live, beside && stopping ? 2 : 4);
    home.left(live);
    if (home.own && home.own->shared) {
      if (live_left(live) == 1) home.own->shared = false;
      else home.keep(KEEP_MS + 3000); // the core ends the other windows after KEEP_MS, and they use it until then
    }
    if (failed) {
      if (home.own) home.reopen = true;
      if (crowded) home.failed = true; // a monitor that comes back by itself must not go round in circles
      home.keep(0);
    }
    live_close(live);
    hand.finish();
    source.end();
    say(State::Ready, "viewer", "session ended");
    return failed;
  }
};

int main(int argc, char **argv) try {
  if (argc == 4 && !strcmp(argv[1], "--hold-display")) {
    if (!Rules().run(argv[2], argv[3])) return 0;
    // Never leave the monitor off. Without our connection a reload turns it on.
    return Desktop::request("reload") != "ok";
  }
  if (int done = live_recognize(); done >= 0) return done;
  signal(SIGPIPE, SIG_IGN);
  for (int sig : {SIGTERM, SIGINT}) signal(sig, [](int) { if (Renew::state != Renew::Streaming) _exit(0); stopping = 1; });
  // The code that a new device shows, typed over SSH or in a session.
  if (argc > 2 && !strcmp(argv[1], "--pair") && argv[2][0] != '-')
    return live_share_type_code(argv[2], argc > 3 ? uint32_t(atoi(argv[3])) : 0) == 1 ? 0 : 1;
  if (argc == 2 && !strcmp(argv[1], "--ask")) {
    Desk desk;
    if (desk.lacks().empty()) return 0;
    Portal portal;
    if (!portal.open(desk.dataControl, true)) return portal.refused ? REFUSED : 1;
#ifdef HAVE_LIBEI
    Portal extra;
    if (!extra.open(desk.dataControl, true, true)) fprintf(stderr, "Sharing without a separate display\n");
#endif
    return 0;
  }
  const bool given = argc > 1 && argv[1][0] != '-'; // an address, which --lan can do without
  const auto usage = [] {
    return fprintf(stderr, "usage: laminar-wayland (--lan | IP[:PORT] [--lan]) [--output NAME] [--page PORT] [--portal] [--once] [--check] [--view-only] [--no-audio] [--list-viewers | --remove-viewer ID]\n"
                           "       --lan shares on your home network, IP on this computer (127.0.0.1) or its Tailscale address\n"
                           "       laminar-wayland --ask   ask the desktop anew, save its answer and exit\n"
                           "       laminar-wayland --pair CODE [NUMBER]   the 4 digits that a new device shows\n"), 1;
  };
  std::string output;
  Reach reach;
  const char *remove = nullptr;
  bool list = false, portal = false, own = false, automatic = false, once = false, check = false;
  for (int i = given ? 2 : 1; i < argc; ++i) {
    std::string_view a = argv[i];
    if (a == "--output" && i + 1 < argc) output = argv[++i];
    else if (a == "--lan") reach.lan = true;
    else if (a == "--view-only") viewOnly = true;
    else if (a == "--no-audio") Reach::noAudio = true;
    else if (a == "--beside" && i + 1 < argc) beside = argv[++i];
    else if (a == "--page" && i + 1 < argc) {
      char *end;
      long port = strtol(argv[++i], &end, 10);
      if (!*argv[i] || *end || port < 0 || port > 65535) return usage();
      page = port;
    }
    else if (a == "--list-viewers") list = true;
    else if (a == "--remove-viewer" && i + 1 < argc) remove = argv[++i];
    else if (a == "--portal") portal = true;
    else if (a == "--pair") own = true; // as in the X11 host
    else if (a == "--pair-auto") automatic = true;
    else if (a == "--once") once = true;
    else if (a == "--check") check = true;
    else throw std::runtime_error("Unknown host option");
  }
  if (check) {
    Desk desk;
    printf("%s\n", desk.lacks().empty() ? "This desktop shares its screen directly" : ("This desktop has to be asked through its portal: no " + desk.lacks()).c_str());
    for (auto &o : desk.outputs) printf("%s %ux%u at %d,%d %.2f Hz\n", o->id.c_str(), o->w, o->h, o->x, o->y, o->hz / 1000.);
    return !desk.lacks().empty();
  }
  if (!given && !reach.lan) return usage();
  const std::string addr = Reach::address(given ? argv[1] : "", reach.lan, beside);
  Vault vault("wayland", addr, !viewOnly && !list && !remove);
  Settings settings{};
  if (!beside || list || remove) {
    auto one = vault.lock();
    vault.start(settings);
    if (list || remove) return Reach::viewers(vault, settings, remove);
  }
  int av1 = getenv("LAMINAR_NO_HARDWARE") ? -1 : Video::av1();
  if (av1 < 0) {
    av1 = 0, cuda = nullptr;
    try {
      if (getenv("LAMINAR_NO_HARDWARE")) throw std::runtime_error("LAMINAR_NO_HARDWARE is set");
      Vaapi(256, 256);
    } catch (const std::exception &e) {
      fprintf(stderr, "%s\n", e.what());
      // Intel with the driver that Ubuntu and Debian install: no HEVC, but H.264.
      if (!getenv("LAMINAR_NO_HARDWARE")) try {
        Video::chip();
        Video::h264 = true;
      } catch (const std::exception &e) { fprintf(stderr, "%s\n", e.what()); }
      if (!Video::h264) OpenH264(256, 256), Video::processor = true;
      live_processor();
    }
  }
  // A desktop that asks each time would wait for somebody at the computer.
  if (!beside) Renew::watch([] { return Portal::asks.load(); });
  Screens home(portal, output);
  if (!beside) {
    if (getenv("HYPRLAND_INSTANCE_SIGNATURE") && !Screens::recover()) return 1;
    Programs::share(home.apps = new StartIn);
    live_monitors(Screens::tell);
  }
  std::unique_ptr<Live, decltype(&live_free)> live{live_new(1), live_free};
  std::string again = "%at\n--beside\n%monitor";
  if (portal) again += "\n--portal";
  if (viewOnly) again += "\n--view-only";
  if (!further(live.get(), settings, vault, beside, again)) return 1;
  if (!beside) vault.watchLogin();
  int result = 1;
  do {
    if (!home.timer.joinable() && !home.physical(live.get())) {
      if (home.own && home.own->refused) return REFUSED;
      if (!live_listening(live.get()) || beside) return 1;
      home.own.reset();
      sleep(1);
      continue;
    }
    result = Host(live.get()).run(addr.c_str(), vault, reach, settings, home, std::exchange(own, false) && automatic, av1);
    if (beside && !live_listening(live.get())) break;
    if (!home.timer.joinable() && home.own && home.own->refused) return REFUSED;
    if (stopping && home.direct) {
      if (home.apps) home.apps->back(true);
      _exit(0); // the helpers restore the desktop on EOF
    }
    if (!beside) home.depart();
    if (result && !once) sleep(1);
  } while (!once && !stopping && Renew::state != Renew::Ending);
  return result;
} catch (const std::exception &e) {
  fprintf(stderr, "%s\n", e.what());
  return 1;
}
