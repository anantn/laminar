// The Wayland host as a program of its own, until the X11 one picks between the two.
// One authenticated session at a time on the person's own desktop.
#include "note.h"
#include "Feel.h"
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
#include "../audio.h"
#include "../locked.h"

static volatile sig_atomic_t stopping = 0;

// One way to a desktop: its pictures, its pointer and what the viewer's hands do there.
struct Way {
  std::string id;
  bool refused = false; // the person at the computer said no
  virtual ~Way() = default;
  virtual bool open(const std::string &want, unsigned most, unsigned &w, unsigned &h) = 0;
  virtual void clipboard(Live *live) {
    if (live_clipboard(live, getenv("WAYLAND_DISPLAY") ?: "wayland-0") < 0) fprintf(stderr, "No clipboard\n");
  }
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
  bool open(const std::string &want, unsigned, unsigned &w, unsigned &h) override {
    if (!shown.open(want, w, h) || !hands.open(shown.id)) return false;
    id = shown.id;
    arrow = std::make_unique<Arrow>(hands.desk);
    return arrow->open(*hands.desk.find(id));
  }
  bool prepare() override { return shown.prepare(); }
  void start(int most) override { shown.start(most); }
  bool turn() override { return hands.desk.turn(0) && (arrow->look(), true); }
  void pointer(Live *live, bool place, unsigned w, unsigned h) override {
    // Hyprland says it in the desktop's units.
    if (place) Teller::place(live, arrow->here, double(arrow->x) * w / hands.width, double(arrow->y) * h / hands.height, w, h);
    arrow->report(live, w, h, hands.locked);
  }
  Capture &screen() override { return shown; }
  Hand &hand() override { return hands; }
};

// KDE, GNOME and others that ask the person first.
struct Polite : Way {
  explicit Polite(bool managed) : managed(managed) {}
  bool managed;
  Portal portal;
  void clipboard(Live *live) override {
    if (managed) Way::clipboard(live);
    else portal.clip = live_clip_portal(live, portal.enabled);
  }
  Asked hands{portal};
  Teller teller;
  Flow flow;
  bool open(const std::string &, unsigned most, unsigned &w, unsigned &h) override {
    if (!portal.open(managed)) return refused = portal.refused, false;
    int fd = portal.pictures();
    if (fd < 0 || !flow.open(fd, portal.node, most, w, h)) return false;
    id = portal.id.find_first_not_of("0123456789") == std::string::npos ? "the screen" : portal.id; // GNOME only counts them
    hands.width = portal.width ? portal.width : w, hands.height = portal.height ? portal.height : h;
    return true;
  }
  bool prepare() override { return flow.prepare(); }
  void start(int) override { portal.listen(), hands.wake(), flow.start(); }
  bool turn() override { return portal.turn(); }
  void pointer(Live *live, bool place, unsigned w, unsigned h) override {
    Flow::Pointer now;
    {
      std::lock_guard lock(flow.mutex);
      now.here = flow.arrow.here, now.x = flow.arrow.x, now.y = flow.arrow.y;
      if ((now.fresh = std::exchange(flow.arrow.fresh, false))) now = flow.arrow, now.fresh = true;
    }
    if (place) Teller::place(live, now.here, now.x, now.y, w, h);
    if (now.fresh) teller.picture(live, now.here ? std::move(now.bgra) : std::vector<uint32_t>{}, now.here ? now.w : 0, now.here ? now.h : 0, now.hotX, now.hotY, w, h, hands.locked);
  }
  Capture &screen() override { return flow; }
  Hand &hand() override { return hands; }
};

static std::unique_ptr<Way> way(bool portal) {
  Desk desk;
  if (!portal && desk.lacks().empty()) return std::make_unique<Direct>();
  return std::make_unique<Polite>(desk.dataControl);
}

// The person at the computer said no. Asked again only when they start the host again
// (package/laminar.service knows this number).
static constexpr int REFUSED = 77;

struct Host {
  explicit Host(Live *l) : live(l) {}
  Live *live;
  Monitor audio;
  std::chrono::steady_clock::time_point soundRetry{};
  Video video;
  std::unique_ptr<Way> way;
  Rate rate;
  bool failed = false;

  ~Host() {
    video.wait();
    live_settle(live);
  }
  int service(uint64_t now) {
    way->hand().release(now * 1e-9);
    if (!way->turn()) return fprintf(stderr, "The desktop ended the sharing\n"), failed = true, -1;
    auto clock = std::chrono::steady_clock::now();
    if (clock >= soundRetry && !audio.pump(live)) {
      if (soundRetry == decltype(soundRetry){}) fprintf(stderr, "No sound: Pulse monitor unavailable, trying again every second\n");
      audio.~Monitor();
      new (&audio) Monitor();
      soundRetry = clock + std::chrono::seconds(1);
    }
    if (!failed) failed = !way->screen().poll(video, live);
    return failed || stopping ? -1 : 250;
  }
  int run(const char *addr, const Vault &vault, const Reach &reach, Settings &s, const std::string &output, bool portal, bool ownCode, int av1) {
    unsigned w, h;
    way = ::way(portal);
    if (!way->open(output, 120, w, h)) return way->refused ? REFUSED : 1;
    auto &hand = way->hand();
    s.width = w, s.height = h, s.scale = s.mirror = 1, s.phone_session = 0;
    if (live_reports(live, (std::string(getenv("HOME")) + "/.laminar").c_str()) < 1) return 1;
    Adapter adapter{};
    adapter.inject = [](void *p, Action a) {
      auto me = static_cast<Host *>(p);
      auto &hand = me->way->hand();
      if (!hand.inject(a)) return false;
      if (a.kind == 1 || a.kind == 8) live_pointer(me->live, hand.x / (hand.w - 1), hand.y / (hand.h - 1));
      return true;
    };
    adapter.surface = [](void *p, unsigned w, unsigned h, bool av1, const VideoSettings *s, uint8_t *dst, size_t cap, uint8_t *qp) {
      auto me = static_cast<Host *>(p);
      auto n = me->video.encode(w, h, av1, *s, dst, cap, qp);
      if (!n) me->failed = true;
      me->rate.update(s->bps);
      return n;
    };
    adapter.cursor = [](void *p, bool place) {
      auto me = static_cast<Host *>(p);
      auto &hand = me->way->hand();
      me->way->pointer(me->live, place, hand.w, hand.h);
    };
    static Locked locked;
    adapter.locked = [] { return locked.now(); };
    adapter.sure = [] { return locked.sure(); };
    live_adapter(live, adapter);
    live_recognizer(live, nullptr);
    live_screens(live, 2); // this screen as it is
    way->clipboard(live);
    reach.listen(live, vault);
    if (ownCode) live_show_code(live); // as in the X11 host: for tests
    live_pairing(live, [](int event, const char *text, unsigned) {
      if (!event || event == 4) return 1;
      if (event == 5) return Reach::asked(text, "laminar-wayland"), 1;
      if (event == 6) return Reach::letIn(text);
      if (event == 1) fprintf(stderr, "Pair %s\n", text);
      if (event == 3) say(State::Ready, "Pairing", "too many attempts, locked for 30 s");
      return int(event != 2);
    }, 1);
    vault.load(s);
    if (!live_listening(live)) Reach::wait(addr);
    say(State::Ready, "Sharing " + way->id, std::string("listening on ") + addr);
    reach.announce(live, s);
    const Settings before = s;
    while (live_open(live, addr, "", "", "", &s) < 0)
      if (!live_listening(live)) return 1;
    Renew::Serving on;
    if (!on.admitted) return live_end(live, 4), live_close(live), 0;
    // As in the X11 host: the list on file counts, not the one from before the wait.
    try {
      Settings onFile = before;
      onFile.length = 0;
      vault.load(onFile);
      if (live_settle_pairings(live, &s, &onFile) < 1) throw std::runtime_error("settle failed");
    } catch (const std::exception &e) {
      return fprintf(stderr, "Pairings unreadable after the wait, session refused: %s\n", e.what()), live_close(live), 2;
    }
    if (live_pairings(live, &s) < 1) return live_close(live), 2;
    if (live_new_pairing(live)) vault.save(s);
    hand.w = w, hand.h = h;
    if (w != s.width || h != s.height || !video.setup(w, h) || !way->prepare()) return live_close(live), 1;
    live_surface(live, this, av1, &w, &h);
    int hz = live_game(live, -1) == 120 ? 120 : 60;
    way->start(hz);
    say(State::Streaming, "viewer", std::to_string(w) + "×" + std::to_string(h) + " · " + std::to_string(hz) + " Hz");
    auto yes = [](void *) { return true; };
    Renew::state = Renew::Streaming;
    live_host_run(live, this, yes, yes, [](void *p, uint64_t t, uint64_t) { return static_cast<Host *>(p)->service(t); });
    Renew::state = Renew::Admitted;
    if (stopping || failed) live_end(live, 4);
    live_close(live);
    hand.finish();
    say(State::Ready, "viewer", "session ended");
    return failed;
  }
};

int main(int argc, char **argv) try {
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
    return portal.open(desk.dataControl, true) ? 0 : portal.refused ? REFUSED : 1;
  }
  const bool given = argc > 1 && argv[1][0] != '-'; // an address, which --lan can do without
  const auto usage = [] {
    return fprintf(stderr, "usage: laminar-wayland (--lan | IP[:PORT] [--lan]) [--output NAME] [--portal] [--once] [--check] [--list-viewers | --remove-viewer ID]\n"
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
  const std::string addr = Reach::address(given ? argv[1] : "", reach.lan);
  Vault vault("wayland", addr);
  Settings settings{};
  vault.load(settings);
  if (list || remove) return Reach::viewers(vault, settings, remove);
  int av1 = getenv("LAMINAR_NO_HARDWARE") ? -1 : Video::av1();
  if (av1 < 0) {
    av1 = 0, cuda = nullptr;
    try {
      if (getenv("LAMINAR_NO_HARDWARE")) throw std::runtime_error("LAMINAR_NO_HARDWARE is set");
      Vaapi(256, 256);
    } catch (const std::exception &e) {
      fprintf(stderr, "%s\n", e.what());
      OpenH264(256, 256);
      Video::processor = true;
      live_processor();
    }
  }
  // A desktop that asks each time would wait for somebody at the computer.
  Renew::watch([] { return Portal::asks.load(); });
  std::unique_ptr<Live, decltype(&live_free)> live{live_new(1), live_free};
  int result;
  do {
    result = Host(live.get()).run(addr.c_str(), vault, reach, settings, output, portal, std::exchange(own, false) && automatic, av1);
    if (result == REFUSED) break;
    if (result && !once) sleep(1);
  } while (!once && !stopping && Renew::state != Renew::Ending);
  return result;
} catch (const std::exception &e) {
  fprintf(stderr, "%s\n", e.what());
  return 1;
}
