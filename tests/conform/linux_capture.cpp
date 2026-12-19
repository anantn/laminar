#define LAMINAR_NOTE_STDERR
#define CARD_TEST
// The one pass over a captured picture against the plain way to do each part of
// it: opaque pixels, whether anything changed, and which squares did, against
// the last publication and against the picture the encoder owns.
//   linux_capture            checks, needs no display
//   linux_capture :DISPLAY   times real captures too, and draws nothing
//   linux_capture :DISPLAY draw   covers the display with a test picture, and
//                                 checks that each one drawn wakes the capture
//   linux_capture :DISPLAY small [N]   small squares drawn on a still screen, read by the X
//                                 server and by the card: how long each takes to be seen
//   linux_capture :DISPLAY exact [N]   parts of all sizes drawn: each picture must be the whole
//                                 screen as the X server reads it, dot for dot. Also while a
//                                 small square moves all the time and others come and go again
//   linux_capture :DISPLAY stuck [busy]   the card shows an old picture, from the start or later:
//                                 it must never get through, and the X server must take over.
//                                 busy: beside a program that fills the card, where that is slow
//   linux_capture :DISPLAY pointer   a pointer too large for the card, which the X server
//                                 draws into the screen: no picture may show it for long
//   linux_capture :DISPLAY flips DIR   as late: a game whose pictures come without a report
//   linux_capture :DISPLAY late DIR   the display is Xvfb -fbdir DIR. A picture that
//                                 comes 10 ms after its report must not wait long
#include <array>
#include <cstring>
#include <memory>
#include <random>
#include <stdexcept>
#include <thread>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/shm.h>
#include <sys/stat.h>
#include <poll.h>
#include "Live.h"
#include "hosts/linux/video.h"
#include "hosts/linux/capture.h"

// The host library's clock, so this builds without the library.
extern "C" uint64_t live_clock() {
  return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();
}
static double ms() {
  return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now().time_since_epoch()).count();
}
static void report(const char *name, std::vector<double> t) {
  std::sort(t.begin(), t.end());
  printf("%-22s p50 %5.2f  p95 %5.2f  p99 %5.2f ms\n", name, t[t.size() / 2], t[t.size() * 95 / 100], t[t.size() * 99 / 100]);
}
// Begins at a page, as shared memory does.
template <class T> struct Paged {
  using value_type = T;
  T *allocate(size_t n) { return static_cast<T *>(::operator new(n * sizeof(T), std::align_val_t(4096))); }
  void deallocate(T *p, size_t) { ::operator delete(p, std::align_val_t(4096)); }
  bool operator==(const Paged &) const { return true; }
};
struct Picture : Slot {
  std::vector<uint32_t, Paged<uint32_t>> bytes;
  XImage image{};
  Picture(unsigned w, unsigned h) : bytes(w * h) {
    image.width = w, image.height = h, image.bytes_per_line = 4 * w;
    image.data = reinterpret_cast<char *>(bytes.data());
    im = &image;
  }
  ~Picture() { im = nullptr; }
};

static std::vector<uint32_t> plain(const Picture &a, const Picture &b) {
  unsigned w = a.image.width, across = (w + 63) / 64;
  std::vector<uint32_t> squares(across * ((a.image.height + 63) / 64));
  for (size_t i = 0; i < a.bytes.size(); ++i)
    if (a.bytes[i] != b.bytes[i]) squares[i / w / 64 * across + i % w / 64] = 1;
  return squares;
}
static bool same(const std::vector<uint32_t> &map, const std::vector<uint32_t> &want) {
  return std::equal(map.begin(), map.end(), want.begin(), want.end(), [](auto a, auto b) { return !a == !b; });
}

static int check(unsigned w, unsigned h) {
  std::mt19937 random(w * h);
  Picture a(w, h), b(w, h), c(w, h);
  std::array<Picture *, 3> all{&a, &b, &c};
  Compare compare;
  int now = 2, last = 0, front = 0, changed = 0;
  auto screen = a.bytes; // as the X server has it, with any alpha
  for (int i = 0; i < 400; ++i) {
    // Nothing, single pixels, rectangles, and now and then the whole screen.
    for (int n = random() % 4; n--;) {
      unsigned x = random() % 4 ? random() % w : w - 1, y = random() % 4 ? random() % h : h - 1;
      unsigned right = i % 3 ? x + 1 : std::min<unsigned>(w, x + random() % 300), low = i % 3 ? y + 1 : std::min<unsigned>(h, y + random() % 200);
      if (i % 50 == 49) x = y = 0, right = w, low = h;
      uint32_t colour = random();
      for (; y < low; ++y) std::fill(&screen[y * w + x], &screen[y * w] + right, colour);
    }
    // A picture that goes back to what it was must read as unchanged.
    if (i % 7 == 6) screen = all[front]->bytes;
    auto &picture = *all[now];
    // Every other one from the card's buffer, bottom row first.
    std::vector<uint32_t> upward;
    if (i % 2) {
      for (unsigned y = h; y--;) upward.insert(upward.end(), &screen[y * w], &screen[y * w] + w);
      std::fill(picture.bytes.begin(), picture.bytes.end(), random());
    } else {
      picture.bytes = screen;
    }
    bool any = compare(picture, *all[last], *all[front], i % 2 ? &upward[(h - 1) * w] : nullptr);
    for (size_t j = 0; j < screen.size(); ++j)
      if (picture.bytes[j] != (screen[j] | 0xff000000)) return printf("%ux%u: not opaque\n", w, h), 1;
    auto want = plain(picture, *all[last]);
    if (!same(compare.last, want) || !same(compare.front, plain(picture, *all[front])) ||
        any != (std::count(want.begin(), want.end(), 1u) > 0))
      return printf("%ux%u, picture %d: wrong squares\n", w, h, i), 1;
    if (!any) continue;
    ++changed;
    last = now;
    if (random() % 2) front = last; // the encoder took it
    for (now = 0; now == last || now == front;) ++now;
  }
  printf("%ux%u: 400 pictures, %d changed, all as the plain way finds them\n", w, h, changed);
  return 0;
}

// Each row once, however late a thread wakes, and nothing left running after.
static int crew() {
  Crew crew;
  for (unsigned round = 0; round < 50000; ++round) {
    std::vector<int> done(round % 23);
    crew.run(done.size(), [&](unsigned i) {
      if ((round + i) % 97 == 0) std::this_thread::yield();
      ++done[i];
    });
    if (std::count(done.begin(), done.end(), 1) != int(done.size())) return printf("crew, round %u: a row missed or done twice\n", round), 1;
  }
  return printf("crew: every row once\n"), 0;
}

static void time(const char *name, Display *d, unsigned w, unsigned h) {
  std::array<Slot, 3> slots;
  for (auto &s : slots)
    if (d && !s.prepare(d, w, h)) throw std::runtime_error("MIT-SHM");
  Compare compare;
  std::vector<double> get, pass, old;
  for (int i = 0; i < 300; ++i) {
    auto &now = slots[i % 2], &last = slots[~i & 1];
    auto a = ms();
    if (!now.capture(0)) throw std::runtime_error("XShmGetImage");
    auto b = ms();
    compare(now, last, last);
    auto c = ms();
    if (i > 1) get.push_back(b - a), pass.push_back(c - b);
    if (!now.capture(0)) throw std::runtime_error("XShmGetImage");
    b = ms();
    auto px = now.pixels();
    for (unsigned j = 0; j < w * h; ++j) px[j] |= 0xff000000;
    volatile int differs = memcmp(px, last.pixels(), size_t(w) * h * 4);
    (void)differs;
    if (i > 1) old.push_back(ms() - b);
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
  }
  printf("%s %ux%u\n", name, w, h);
  report("XShmGetImage", get), report("one pass", pass), report("before, in two passes", old);
  Card card;
  if (!card.open(d, w, h)) return void(printf("not NVIDIA's X driver: the X server reads the screen\n"));
  slots[0].capture(0);
  auto whole = card.read(0, h);
  slots[1].capture(0);
  size_t moved = 0, wrong = 0;
  for (size_t i = 0; whole && i < size_t(w) * h; ++i) {
    auto a = slots[0].pixels()[i] << 8, b = slots[1].pixels()[i] << 8, c = (whole - i / w * w)[i % w] << 8;
    a != b ? ++moved : wrong += a != c;
  }
  printf("the card reads %zu dots differently, and %zu moved meanwhile\n", wrong, moved);
  if (!whole || wrong > size_t(w) * h / 1000) throw std::runtime_error("The card reads something else");
  get.clear(), pass.clear();
  std::vector<double> strip;
  for (int i = 0; i < 300; ++i) {
    auto a = ms();
    auto from = card.read(0, h);
    auto b = ms();
    if (!from) throw std::runtime_error("glReadPixels");
    compare(slots[i % 2], slots[~i & 1], slots[~i & 1], from);
    auto c = ms();
    card.read(h / 2, 16);
    get.push_back(b - a), pass.push_back(c - b), strip.push_back(ms() - c);
    std::this_thread::sleep_for(std::chrono::milliseconds(5));
  }
  report("the card, whole", get), report("one pass from there", pass), report("the card, 16 rows", strip);
}

enum How { Woken, Early, Bare, Switching, Silent };
static const char *const how_names[] = {"woken", "woken, now and then 6 ms early", "no compositor", "compositor comes and goes", "no reports"};
// Draw at a rate, and take pictures from the mailbox as the host does.
static bool wake(const char *display, double rate, int hz, How how) {
  auto d = XOpenDisplay(display);
  unsigned w = DisplayWidth(d, 0), h = DisplayHeight(d, 0);
  XSetWindowAttributes a{};
  a.override_redirect = True;
  auto window = XCreateWindow(d, DefaultRootWindow(d), 0, 0, w, h, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect, &a);
  auto gc = XCreateGC(d, window, 0, nullptr);
  XMapRaised(d, window);
  // Stand in for a compositor, unless there is one.
  auto owner = XInternAtom(d, "_NET_WM_CM_S0", False);
  bool ours = !XGetSelectionOwner(d, owner);
  if (ours && how != Bare) XSetSelectionOwner(d, owner, window, CurrentTime);
  XSync(d, False);
  auto library = Drawn::lib;
  if (how == Silent) Drawn::lib = nullptr;
  std::vector<double> age;
  double longest = 0;
  uint64_t taken = 0;
  std::vector<unsigned> seen;
  std::vector<uint64_t> drawn(5000);
  int unreported = 0, idle = 0;
  double small = 0; // looks at a few rows
  {
    Capture capture;
    if (!capture.prepare(d, w, h)) throw std::runtime_error("capture");
    capture.start(hz);
    std::atomic<bool> stop = false;
    std::atomic<unsigned> last = 0;
    std::jthread source([&] {
      auto next = std::chrono::steady_clock::now() + std::chrono::milliseconds(300);
      for (unsigned i = 1; !stop && i < drawn.size(); ++i) {
        std::this_thread::sleep_until(next);
        XSetForeground(d, gc, i);
        drawn[i] = live_clock();
        XFillRectangle(d, window, gc, 0, 0, w, h);
        XSync(d, False);
        last = i;
        next += std::chrono::nanoseconds(int64_t(1e9 / rate));
        if (how == Early && i % 40 == 0) next -= std::chrono::milliseconds(6);
        if (how == Switching && ours && i % 30 == 0) XSetSelectionOwner(d, owner, i % 60 ? None : window, CurrentTime);
      }
    });
    for (auto end = ms() + 2800; ms() < end;) {
      std::this_thread::sleep_for(std::chrono::microseconds(250));
      std::lock_guard lock(capture.mutex);
      if (!capture.fresh) continue;
      std::swap(capture.front, capture.mail);
      capture.fresh = false;
      unsigned n = capture.front->pixels()[w * h / 2] & 0xffffff;
      if (!n || n >= drawn.size() || !drawn[n]) continue;
      if (taken) longest = std::max(longest, (capture.front->stamp - taken) / 1e6);
      taken = capture.front->stamp;
      age.push_back((double(capture.front->stamp) - double(drawn[n])) / 1e6);
      unreported += !capture.front->drawn;
      seen.push_back(n);
    }
    stop = true;
    source.join();
    std::this_thread::sleep_for(std::chrono::milliseconds(200));
    { std::lock_guard lock(capture.mutex); capture.fresh = false; }
    std::this_thread::sleep_for(std::chrono::milliseconds(300));
    { std::lock_guard lock(capture.mutex); idle = capture.fresh; }
    small = capture.strip.reads;
  }
  Drawn::lib = library;
  XDestroyWindow(d, window);
  XCloseDisplay(d);
  int skipped = 0;
  for (size_t i = 1; i < seen.size(); ++i) skipped += seen[i] - seen[i - 1] - 1;
  printf("%3g a second into %3d, %s: %zu pictures, %d skipped, %d unreported, longest gap %.1f ms, %.1f small looks a picture\n", rate, hz, how_names[how],
         seen.size(), skipped, unreported, longest, small / std::max<size_t>(seen.size(), 1));
  report("  drawn to captured", age);
  std::sort(age.begin(), age.end());
  if (idle) return printf("still sending when nothing moves\n"), false;
  if (rate <= hz && longest > 2100 / rate) return printf("FAILED: a hitch\n"), false;
  if (how > Early) return true;
  if (rate <= hz && (skipped > 1 || age[age.size() / 2] > 2 || age[age.size() * 9 / 10] > 4 || unreported > 1)) return printf("FAILED\n"), false;
  if (rate > hz && seen.size() > hz * 2.6 + 2) return printf("FAILED: faster than asked\n"), false;
  return true;
}

// A still screen, with a small change once in a while: how often it is read, and how late a change is seen.
static bool still(const char *display, bool compositor, bool reports) {
  auto d = XOpenDisplay(display);
  unsigned w = DisplayWidth(d, 0), h = DisplayHeight(d, 0);
  XSetWindowAttributes a{};
  a.override_redirect = True;
  auto window = XCreateWindow(d, DefaultRootWindow(d), 0, 0, w, h, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect, &a);
  auto gc = XCreateGC(d, window, 0, nullptr);
  XMapRaised(d, window);
  if (auto owner = XInternAtom(d, "_NET_WM_CM_S0", False); compositor && !XGetSelectionOwner(d, owner)) XSetSelectionOwner(d, owner, window, CurrentTime);
  XSync(d, False);
  auto library = Drawn::lib;
  if (!reports) Drawn::lib = nullptr;
  unsigned looks, missed = 0;
  std::vector<double> age;
  {
    Capture capture;
    if (!capture.prepare(d, w, h)) throw std::runtime_error("capture");
    capture.start(60);
    std::this_thread::sleep_for(std::chrono::seconds(1));
    unsigned before = capture.strip.whole;
    std::this_thread::sleep_for(std::chrono::seconds(3));
    looks = (capture.strip.whole - before) / 3;
    for (unsigned i = 1; i <= 20; ++i) {
      std::this_thread::sleep_for(std::chrono::milliseconds(400 + i * 7 % 16));
      { std::lock_guard lock(capture.mutex); capture.fresh = false; }
      XSetForeground(d, gc, i);
      auto at = ms();
      XFillRectangle(d, window, gc, 0, 0, 20, 20);
      XSync(d, False);
      bool found = false;
      while (!found && ms() < at + 300) {
        std::this_thread::sleep_for(std::chrono::microseconds(250));
        std::lock_guard lock(capture.mutex);
        found = capture.fresh && (capture.mail->pixels()[10 * w + 10] & 0xffffff) == i;
      }
      found ? age.push_back(ms() - at) : void(++missed);
    }
  }
  Drawn::lib = library;
  XDestroyWindow(d, window);
  XCloseDisplay(d);
  printf("still, %s, %s: read %u times a second, %u changes missed\n", compositor ? "a compositor" : "no compositor", reports ? "reports" : "no reports", looks, missed);
  if (age.empty()) return false;
  report("  a change is seen after", age);
  std::sort(age.begin(), age.end());
  bool ok = !missed && (!reports || (looks <= 12 && age.back() < 40));
  if (!ok) printf("FAILED\n");
  return ok;
}

// A full-screen game without a compositor that no report comes for, and that stands still now and then.
// Beside it a program that redraws itself unchanged says something was drawn. Only the first change may wait.
static bool flips(const char *display, const std::string &dir, bool beside) {
  auto d = XOpenDisplay(display);
  unsigned w = DisplayWidth(d, 0), h = DisplayHeight(d, 0);
  int file = open((dir + "/Xvfb_screen0").c_str(), O_RDWR);
  struct stat size{};
  if (file < 0 || fstat(file, &size)) return printf("no screen in %s\n", dir.c_str()), false;
  auto screen = static_cast<char *>(mmap(nullptr, size.st_size, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0));
  auto field = [&](int n) { return __builtin_bswap32(reinterpret_cast<uint32_t *>(screen)[n]); };
  auto middle = reinterpret_cast<uint32_t *>(screen + field(0) + 12 * field(19) + size_t(h / 2) * field(12)) + w / 2;
  auto gc = XCreateGC(d, DefaultRootWindow(d), 0, nullptr);
  std::vector<double> first;
  {
    Capture capture;
    if (!capture.prepare(d, w, h)) throw std::runtime_error("capture");
    capture.start(60);
    for (unsigned n = 1, burst = 0; burst < 12; ++burst) {
      for (int i = 0; i < 9; ++i) {
        if (beside) XFillRectangle(d, DefaultRootWindow(d), gc, 0, 0, 20, 20), XSync(d, False);
        std::this_thread::sleep_for(std::chrono::milliseconds(55 + burst));
      }
      for (int i = 0; i < 30; ++i, ++n) {
        *middle = n;
        auto at = ms();
        bool found = false;
        while (ms() < at + (i ? 16.7 : 200) && !(found && (!i || ms() > at + 16.7))) {
          std::this_thread::sleep_for(std::chrono::microseconds(250));
          std::lock_guard lock(capture.mutex);
          if (found || !capture.fresh || (capture.mail->pixels()[size_t(h / 2) * w + w / 2] & 0xffffff) != n) continue;
          found = true;
          if (!i) first.push_back(ms() - at);
        }
        if (!i && !found) first.push_back(999);
      }
    }
  }
  XCloseDisplay(d);
  printf("no reports from a game%s, after each rest its first picture is seen after", beside ? ", others from beside it" : "");
  for (auto t : first) printf(" %.0f", t);
  bool ok = first[0] < 130 && *std::max_element(first.begin() + 1, first.end()) < 40;
  return printf(" ms\n%s", ok ? "" : "FAILED\n"), ok;
}

// One monitor of several (place.h): "exact COUNT X Y WIDTH HEIGHT".
static unsigned partW = 0, partH = 0;
struct Drawing {
  Display *d;
  unsigned w, h;
  Window window;
  GC gc;
  explicit Drawing(const char *display) : d(XOpenDisplay(display)), w(partW ? partW : DisplayWidth(d, 0)), h(partH ? partH : DisplayHeight(d, 0)) {
    XSetWindowAttributes a{};
    a.override_redirect = True;
    window = XCreateWindow(d, DefaultRootWindow(d), place.x, place.y, w, h, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect, &a);
    gc = XCreateGC(d, window, 0, nullptr);
    XMapRaised(d, window);
    auto owner = XInternAtom(d, "_NET_WM_CM_S0", False);
    if (!XGetSelectionOwner(d, owner)) XSetSelectionOwner(d, owner, window, CurrentTime);
    XSync(d, False);
  }
  ~Drawing() { XDestroyWindow(d, window), XCloseDisplay(d); }
  void fill(unsigned colour, unsigned x, unsigned y, unsigned wide, unsigned high) {
    XSetForeground(d, gc, colour);
    XFillRectangle(d, window, gc, x, y, wide, high);
    XFlush(d);
  }
};
static Slot *taken(Capture &capture) {
  std::lock_guard lock(capture.mutex);
  if (!capture.fresh) return nullptr;
  std::swap(capture.front, capture.mail);
  capture.fresh = false;
  return capture.front;
}
static bool small(const char *display, unsigned count) {
  std::vector<double> slowest;
  for (bool x : {true, false, true, false}) {
    Card::off = x;
    Drawing on(display);
    Capture capture;
    if (!capture.prepare(on.d, on.w, on.h)) throw std::runtime_error("capture");
    capture.start(60);
    std::mt19937 random(7);
    // Something that moves first, so the card is trusted.
    for (unsigned i = 0; i < 60; ++i) on.fill(i * 0x040404, 0, 0, on.w, on.h), std::this_thread::sleep_for(std::chrono::milliseconds(16));
    std::vector<double> age;
    unsigned lost = 0;
    for (unsigned i = 1; i <= count; ++i) {
      std::this_thread::sleep_for(std::chrono::milliseconds(150 + random() % 100));
      taken(capture);
      unsigned at = random() % (on.w - 20), y = random() % (on.h - 20);
      auto from = live_clock();
      on.fill(i, at, y, 12, 16);
      bool found = false;
      for (auto end = ms() + 1000; !found && ms() < end; std::this_thread::sleep_for(std::chrono::microseconds(100)))
        if (auto now = taken(capture)) found = (now->pixels()[size_t(y + 8) * on.w + at + 6] & 0xffffff) == i;
      found ? age.push_back((live_clock() - from) / 1e6) : void(++lost);
    }
    printf("%u small squares, read by %s, %u not seen within a second\n", count, x ? "the X server" : "the card", lost);
    if (age.empty() || lost) return printf("FAILED\n"), false;
    report("  drawn to seen", age);
    std::sort(age.begin(), age.end());
    slowest.push_back(age[age.size() * 99 / 100]);
  }
  Card::off = false;
  return std::max(slowest[1], slowest[3]) < std::max(slowest[0], slowest[2]) + 2 || (printf("FAILED: the card sees some later\n"), false);
}
static bool exact(const char *display, unsigned count) {
  Drawing on(display);
  Capture capture;
  Slot truth;
  if (!capture.prepare(on.d, on.w, on.h) || !truth.prepare(on.d, on.w, on.h)) throw std::runtime_error("capture");
  capture.start(60);
  std::mt19937 random(11);
  auto rest = [](int n) { std::this_thread::sleep_for(std::chrono::milliseconds(n)); };
  for (unsigned i = 0; i < 60; ++i) on.fill(i * 0x040404, 0, 0, on.w, on.h), rest(16);
  Card::looks = 0;
  unsigned wrong = 0, alpha = 0;
  for (unsigned i = 0; i < count; ++i) {
    // Some pictures are taken by nobody, as when the encoder is slower.
    for (int n = random() % 4; n >= 0; --n) {
      unsigned part = random() % 8 ? 12 : 1, wide = 1 + random() % (on.w / part), high = 1 + random() % (on.h / part);
      on.fill(random() & 0xffffff, random() % (on.w - wide + 1), random() % (on.h - high + 1), wide, high);
      rest(random() % 40);
      if (random() % 2) taken(capture);
    }
    XSync(on.d, False);
    rest(80);
    if (!truth.capture(1)) return false;
    auto now = taken(capture);
    if (!now) now = capture.front;
    unsigned differ = 0;
    for (size_t p = 0; p < size_t(on.w) * on.h; ++p) differ += (now->pixels()[p] ^ truth.pixels()[p]) << 8 != 0, alpha += now->pixels()[p] >> 24 != 255;
    wrong += differ != 0;
  }
  printf("%u times parts of the screen, compared on the card %u times: %u pictures wrong, %u dots not opaque\n", count, Card::looks.load(), wrong, alpha);
  return (!wrong && !alpha) || (printf("FAILED\n"), false);
}
// A small film: a square moves 60 times a second, so each picture is waited for in its rows, and
// elsewhere parts are drawn at any moment, some for a few ms only. With `pieces` every other square
// of 64 dots in a quarter of the screen changes instead, the most pieces there can be.
static bool film(const char *display, bool plain, bool pieces) {
  Card::plain = plain;
  Drawing on(display);
  Capture capture;
  Slot truth;
  if (!capture.prepare(on.d, on.w, on.h) || !truth.prepare(on.d, on.w, on.h)) throw std::runtime_error("capture");
  capture.start(60);
  std::mt19937 random(13);
  using Clock = std::chrono::steady_clock;
  auto next = Clock::now();
  auto until = [&](std::chrono::microseconds more) { std::this_thread::sleep_until(next + more); };
  constexpr unsigned ground = 0x305070;
  for (unsigned i = 0; i < 60; ++i) on.fill(i * 0x040404, 0, 0, on.w, on.h), next += std::chrono::microseconds(16667), until({});
  on.fill(ground, 0, 0, on.w, on.h);
  Card::looks = 0, capture.strip.again = 0;
  clockid_t clock;
  pthread_getcpuclockid(capture.worker.native_handle(), &clock);
  auto spent = [&] { timespec t; clock_gettime(clock, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; };
  unsigned wrong = 0, alpha = 0, seen = 0, across = on.w / 64, tall = pieces ? on.h / 128 : 1;
  double busy = 0, all = 0;
  std::vector<double> age;
  for (unsigned trial = 0; trial < 30; ++trial) {
    auto before = spent(), began = ms();
    for (unsigned i = 0; i < 40; ++i) {
      next += std::chrono::microseconds(16667);
      until({});
      unsigned colour = random() & 0xffffff;
      auto drawn = live_clock();
      if (!pieces) on.fill(colour, 200, 200, 48, 48);
      for (unsigned y = 0; pieces && y < tall; ++y)
        for (unsigned x = y % 2; x < across; x += 2) on.fill(colour, x * 64, y * 64, 64, 64);
      XSync(on.d, False);
      if (!pieces && random() % 3 == 0) {
        unsigned x = random() % (on.w - 400), y = on.h / 2 + random() % (on.h / 2 - 100), wide = 1 + random() % 400, high = 1 + random() % 100;
        until(std::chrono::microseconds(random() % 14000));
        on.fill(random() & 0xffffff, x, y, wide, high);
        std::this_thread::sleep_for(std::chrono::microseconds(random() % 4000));
        if (random() % 4) on.fill(ground, x, y, wide, high);
        XFlush(on.d);
      }
      until(std::chrono::milliseconds(15));
      if (auto now = random() % 4 ? taken(capture) : nullptr) {
        ++seen;
        if ((now->pixels()[pieces ? 0 : size_t(220) * on.w + 220] & 0xffffff) == colour) age.push_back((now->stamp - drawn) / 1e6);
      }
    }
    busy += spent() - before, all += ms() - began;
    XSync(on.d, False);
    std::this_thread::sleep_for(std::chrono::milliseconds(150));
    if (!truth.capture(1)) return false;
    auto now = taken(capture);
    if (!now) now = capture.front;
    unsigned differ = 0;
    for (size_t p = 0; p < size_t(on.w) * on.h; ++p) differ += (now->pixels()[p] ^ truth.pixels()[p]) << 8 != 0, alpha += now->pixels()[p] >> 24 != 255;
    wrong += differ != 0;
    next = Clock::now();
  }
  Card::plain = false;
  printf("%s, %s: %u pictures, %u compared on the card, %u looked at twice, the capture's thread %.1f%% busy; %u of 30 wrong, %u dots not opaque\n",
         pieces ? "many pieces" : "a small film", plain ? "all of the screen read" : "compared on the card", seen, Card::looks.load(), capture.strip.again.load(), 100 * busy / all, wrong, alpha);
  if (!age.empty()) report("  drawn to captured", age);
  return (!wrong && !alpha) || (printf("FAILED\n"), false);
}
static bool stuck(const char *display, bool start, bool busy) {
  Drawing on(display);
  Capture capture;
  if (!capture.prepare(on.d, on.w, on.h)) throw std::runtime_error("capture");
  Card::stuck = start;
  capture.start(60);
  unsigned last = 0, old = 0, count = 0;
  for (unsigned i = 1; i <= 240; ++i) {
    on.fill(i, 0, 0, on.w, on.h);
    if (i == 90) Card::stuck = true;
    std::this_thread::sleep_for(std::chrono::milliseconds(16));
    if (auto now = taken(capture)) {
      unsigned n = now->pixels()[on.w * (on.h / 2)] & 0xffffff;
      if (n <= 240) old += n < last, last = n, ++count;
    }
  }
  std::this_thread::sleep_for(std::chrono::milliseconds(300));
  if (auto now = taken(capture)) last = now->pixels()[on.w * (on.h / 2)] & 0xffffff;
  Card::stuck = false;
  printf("the card stuck %s: %u pictures, %u old ones, the last is %u of 240\n", start ? "from the start" : "after 90", count, old, last);
  return (!old && last == 240 && count > (busy ? 40 : 200)) || (printf("FAILED\n"), false);
}

struct Colour { unsigned short red, green, blue, alpha; };
extern "C" {
XID XRenderCreatePicture(Display *, XID, void *, unsigned long, void *);
void *XRenderFindStandardFormat(Display *, int);
void XRenderFillRectangle(Display *, int, XID, const Colour *, int, int, unsigned, unsigned);
Cursor XRenderCreateCursor(Display *, XID, unsigned, unsigned);
}
static bool pointer(const char *display, bool busy) {
  auto lib = dlopen("libXrender.so.1", RTLD_NOW);
  if (!lib) return printf("no libXrender\n"), false;
#define RENDER(name) reinterpret_cast<decltype(&name)>(dlsym(lib, #name))
  Drawing on(display);
  Window root, child;
  int x, y, left, top;
  unsigned keys;
  XQueryPointer(on.d, DefaultRootWindow(on.d), &root, &child, &x, &y, &left, &top, &keys);
  Capture capture;
  if (!capture.prepare(on.d, on.w, on.h)) throw std::runtime_error("capture");
  on.fill(0x204060, 0, 0, on.w, on.h);
  capture.start(60);
  bool ok = true;
  for (int size : {32, 300, 32}) {
    auto pixmap = XCreatePixmap(on.d, on.window, size, size, 32);
    auto picture = RENDER(XRenderCreatePicture)(on.d, pixmap, RENDER(XRenderFindStandardFormat)(on.d, 0 /* ARGB32 */), 0, nullptr);
    Colour red{0xffff, 0, 0, 0xffff};
    RENDER(XRenderFillRectangle)(on.d, 1 /* source */, picture, &red, 0, 0, size, size);
    XDefineCursor(on.d, on.window, RENDER(XRenderCreateCursor)(on.d, picture, size / 2, size / 2));
    int shown = 0, count = 0, last = 0;
    for (unsigned i = 0; i < 180; ++i) {
      XWarpPointer(on.d, None, on.window, 0, 0, 0, 0, on.w / 2 + i, on.h / 2);
      on.fill(i * 0x000201 + 1, 0, on.h / 8, on.w, 64); // something that moves elsewhere
      std::this_thread::sleep_for(std::chrono::milliseconds(16));
      auto now = taken(capture);
      if (!now) continue;
      bool red = (now->pixels()[size_t(on.h / 2) * on.w + on.w / 2 + 60] & 0xffffff) == 0xff0000;
      ++count;
      if (red) ++shown, last = i + 1;
    }
    // It is looked for four times a second, and only counts on rows that stand still meanwhile.
    printf("a pointer of %dx%d: in %d of %d pictures, the last after %.1f s\n", size, size, shown, count, last * .016);
    ok &= last < (size > 256 ? 120 : 1) && count > (busy ? 30 : 100);
  }
  XWarpPointer(on.d, None, DefaultRootWindow(on.d), 0, 0, 0, 0, x, y);
  XSync(on.d, False);
  return ok || (printf("FAILED\n"), false);
}

// A letter typed on a still screen, after something was redrawn as it was. With
// vertical sync the report comes first. Writing to the screen's own memory shows
// a picture the server has not reported. Without a compositor only the first part.
static bool late(const char *display, const std::string &dir, bool composited) {
  auto d = XOpenDisplay(display);
  unsigned w = DisplayWidth(d, 0), h = DisplayHeight(d, 0);
  int file = open((dir + "/Xvfb_screen0").c_str(), O_RDWR);
  struct stat size{};
  if (file < 0 || fstat(file, &size)) return printf("no screen in %s\n", dir.c_str()), false;
  auto screen = static_cast<char *>(mmap(nullptr, size.st_size, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0));
  auto field = [&](int n) { return __builtin_bswap32(reinterpret_cast<uint32_t *>(screen)[n]); };
  auto middle = reinterpret_cast<uint32_t *>(screen + field(0) + 12 * field(19) + size_t(h / 2) * field(12)) + w / 2;
  XSetWindowAttributes a{};
  a.override_redirect = True;
  auto window = XCreateWindow(d, DefaultRootWindow(d), 0, 0, w, h, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect, &a);
  auto gc = XCreateGC(d, window, 0, nullptr);
  XMapRaised(d, window);
  if (composited) XSetSelectionOwner(d, XInternAtom(d, "_NET_WM_CM_S0", False), window, CurrentTime);
  XSync(d, False);
  std::vector<double> age, after;
  {
    Capture capture;
    if (!capture.prepare(d, w, h)) throw std::runtime_error("capture");
    capture.start(60);
    auto redraw = [&] { XFillRectangle(d, window, gc, 0, 0, 64, 64), XSync(d, False); };
    auto rest = [](int n) { std::this_thread::sleep_for(std::chrono::milliseconds(n)); };
    rest(500);
    for (unsigned i = 1; i <= 20; ++i) {
      redraw();
      rest((composited ? 200 : 400) + i * 7); // the screen rests by then
      redraw();
      auto reported = live_clock();
      rest(10);
      *middle = i;
      for (auto end = ms() + 300; ms() < end;) {
        rest(1);
        std::lock_guard lock(capture.mutex);
        if (!capture.fresh) continue;
        std::swap(capture.front, capture.mail);
        capture.fresh = false;
        if ((capture.front->pixels()[w * (h / 2) + w / 2] & 0xffffff) != i) continue;
        age.push_back((capture.front->stamp - reported) / 1e6);
        break;
      }
    }
    // Now and then a look comes between a picture and its report. The letters after that
    // must not wait for a timer, nor after a look that finds nothing.
    auto seen = [&](unsigned n) {
      for (auto end = ms() + 300; ms() < end; rest(1)) {
        auto now = taken(capture);
        if (now && (now->pixels()[w * (h / 2) + w / 2] & 0xffffff) == n) return now->stamp;
      }
      return uint64_t(0);
    };
    rest(200);
    if (composited) *middle = 100;
    if (composited && !seen(100)) return printf("FAILED: not found without a report\n"), false;
    redraw();
    for (unsigned i = 1; composited && i <= 60; ++i) {
      rest(150 + i * 3);
      XSetForeground(d, gc, i);
      auto from = live_clock();
      XFillRectangle(d, window, gc, 0, 0, w, h), XSync(d, False);
      if (auto at = seen(i)) after.push_back((at - from) / 1e6);
    }
  }
  XCloseDisplay(d);
  if (age.size() < 20 || after.size() < (composited ? 60 : 0)) return printf("only %zu of 20 and %zu of 60 captured\n", age.size(), after.size()), false;
  report(composited ? "report to captured" : "report to captured, without a compositor", age);
  if (!composited) return *std::max_element(age.begin(), age.end()) < 30 || (printf("FAILED\n"), false);
  report("drawn to captured, after a look before a report", after);
  std::sort(after.begin(), after.end());
  return (*std::max_element(age.begin(), age.end()) < 30 && after[56] < 4) || (printf("FAILED\n"), false);
}

// A video in a window whose pictures appear some time after their reports, as on
// a graphics card, and letters typed below it.
// With `stops` the video plays a few pictures at a time, and each letter is the last
// change for a while: it must not stay unseen.
// With from > to nobody types, and after 100 pictures they come that much sooner after
// their reports: only the first two may be found late.
static bool video(const char *display, const std::string &dir, double rate, int from, int to, bool stops = false) {
  auto d = XOpenDisplay(display);
  unsigned w = DisplayWidth(d, 0), h = DisplayHeight(d, 0);
  int file = open((dir + "/Xvfb_screen0").c_str(), O_RDWR);
  struct stat size{};
  if (file < 0 || fstat(file, &size)) return printf("no screen in %s\n", dir.c_str()), false;
  auto screen = static_cast<char *>(mmap(nullptr, size.st_size, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0));
  auto field = [&](int n) { return __builtin_bswap32(reinterpret_cast<uint32_t *>(screen)[n]); };
  auto row = [&](unsigned y) { return reinterpret_cast<uint32_t *>(screen + field(0) + 12 * field(19) + size_t(y) * field(12)); };
  XSetWindowAttributes a{};
  a.override_redirect = True;
  auto window = XCreateWindow(d, DefaultRootWindow(d), 0, 0, w, h, 0, CopyFromParent, InputOutput, CopyFromParent, CWOverrideRedirect, &a);
  auto gc = XCreateGC(d, window, 0, nullptr);
  XMapRaised(d, window);
  XSetSelectionOwner(d, XInternAtom(d, "_NET_WM_CM_S0", False), window, CurrentTime);
  XSync(d, False);
  // Every 40 pictures the video goes to the other half.
  unsigned top = h / 8, half = h * 3 / 8, left = w / 8, right = w * 5 / 8, below = h * 7 / 8;
  std::vector<std::atomic<uint64_t>> shown(4000), typed(4000);
  std::vector<double> age, letters;
  int torn = 0, skipped = 0, late = 0;
  bool sooner = from > to;
  double small = 0;
  unsigned before = 0, letter = 0;
  {
    Capture capture;
    if (!capture.prepare(d, w, h)) throw std::runtime_error("capture");
    capture.start(60);
    std::atomic<bool> stop = false;
    std::atomic<unsigned> paused = 0;
    std::mutex server;
    auto redraw = [&] { std::lock_guard lock(server); XFillRectangle(d, window, gc, 0, 0, 8, 8), XSync(d, False); };
    std::jthread player([&] {
      auto next = std::chrono::steady_clock::now() + std::chrono::milliseconds(500);
      for (unsigned i = 1; !stop && i < shown.size(); ++i) {
        std::this_thread::sleep_until(next);
        redraw();
        std::this_thread::sleep_until(next + std::chrono::milliseconds(sooner ? i > 100 ? to : from : from + i * 7 % (to - from + 1)));
        unsigned y = sooner ? top : top + i / 40 % 2 * half;
        for (auto end = y + half; y < end; ++y) std::fill(row(y) + left, row(y) + right, i);
        shown[i] = live_clock();
        if (stops && i % 8 == 0) {
          paused = i / 8;
          next += std::chrono::milliseconds(400);
        }
        next += std::chrono::nanoseconds(int64_t(1e9 / rate));
      }
    });
    std::jthread typist([&] {
      for (unsigned i = 1; !stop && !sooner; ++i) {
        if (stops) {
          for (unsigned now = paused; !stop && paused == now;) std::this_thread::sleep_for(std::chrono::microseconds(100));
          std::this_thread::sleep_for(std::chrono::microseconds(i * 7919 % 90000));
        } else {
          std::this_thread::sleep_for(std::chrono::microseconds(83000 + i % 13 * 2700));
        }
        redraw();
        std::this_thread::sleep_for(std::chrono::milliseconds(from));
        for (unsigned y = below; y < below + 16; ++y) std::fill(row(y) + left, row(y) + left + 12, i);
        typed[i] = live_clock();
      }
    });
    for (auto end = ms() + (stops ? 20000 : 6000); ms() < end;) {
      std::this_thread::sleep_for(std::chrono::microseconds(250));
      std::lock_guard lock(capture.mutex);
      if (!capture.fresh) continue;
      std::swap(capture.front, capture.mail);
      capture.fresh = false;
      auto at = [&](unsigned x, unsigned y) { return capture.front->pixels()[size_t(w) * y + x] & 0xffffff; };
      unsigned first = std::max(at(left, top), at(left, top + half)), n = std::max(at(left, top + half - 1), at(left, top + 2 * half - 1)), l = at(left, below + 15);
      torn += first != n;
      auto age_of = [&](uint64_t then) { return then ? std::max(0., (double(capture.front->stamp) - double(then)) / 1e6) : 0.; };
      if (n != before && n < shown.size()) {
        age.push_back(age_of(shown[n]));
        if (before) skipped += n - before - 1;
        before = n;
        late += n > 100 && n <= 200 && age.back() > 1.5;
      }
      if (l != letter && l < typed.size()) letters.push_back(age_of(typed[l])), letter = l;
    }
    stop = true;
    small = capture.strip.reads;
  }
  XCloseDisplay(d);
  if (stops) printf("stops, ");
  printf("%3g a second, there %d to %d ms after the report: %zu pictures, %d skipped, %d torn, %zu letters, %.1f small looks a picture\n", rate, from, to, age.size(), skipped, torn, letters.size(), small / std::max<size_t>(age.size(), 1));
  if (sooner) return report("  picture there to captured", age), printf("  %d found late after the change\n", late), (age.size() > 200 && late <= 2) || (printf("FAILED\n"), false);
  if (age.empty() || letters.empty()) return printf("FAILED: nothing captured\n"), false;
  report("  picture there to captured", age), report("  letter there to captured", letters);
  std::sort(age.begin(), age.end()), std::sort(letters.begin(), letters.end());
  if (stops) return (letters.size() >= 25 && letters.back() < 60) || (printf("FAILED: a letter stayed unseen\n"), false);
  if (letters.size() < 50 || age[age.size() / 2] > 2 || skipped > 6 || torn > int(age.size()) / 5 || letters[letters.size() / 2] > 12) return printf("FAILED\n"), false;
  return true;
}

int main(int argc, char **argv) {
  if (crew() || check(1, 1) || check(66, 66) || check(700, 131) || check(1280, 720) || check(1000, 300)) return 1;
  if (argc < 2) return 0;
  XInitThreads();
  auto d = XOpenDisplay(argv[1]);
  if (!d) return 1;
  if (argc < 3 || (strcmp(argv[2], "stuck") && strcmp(argv[2], "exact") && strcmp(argv[2], "pointer"))) time(argv[1], d, DisplayWidth(d, 0), DisplayHeight(d, 0));
  if (argc < 3) return 0;
  if (!strcmp(argv[2], "late")) return !(argc > 3 && int(late(argv[1], argv[3], true)) & int(late(argv[1], argv[3], false)));
  if (!strcmp(argv[2], "video") && argc > 3) {
    bool ok = true;
    for (int i = 0; i < 3; ++i) ok &= video(argv[1], argv[3], 60, 12, 2);
    if (argc > 4) return !ok;
    for (auto rate : {24., 30., 48., 60.})
      for (auto [from, to] : {std::pair{0, 0}, {2, 2}, {8, 8}, {1, 14}}) ok &= video(argv[1], argv[3], rate, from, to);
    for (auto rate : {30., 60.})
      for (auto [from, to] : {std::pair{0, 0}, {8, 8}, {1, 14}}) ok &= video(argv[1], argv[3], rate, from, to, true);
    return !ok;
  }
  if (!strcmp(argv[2], "pointer")) return !pointer(argv[1], argc > 3);
  if (!strcmp(argv[2], "exact")) {
    if (argc > 7) {
      partW = atoi(argv[6]), partH = atoi(argv[7]);
      place = {atoi(argv[4]), atoi(argv[5]), DisplayHeight(d, 0) - atoi(argv[5]) - int(partH), true};
    }
    bool ok = exact(argv[1], argc > 3 ? atoi(argv[3]) : 200);
    for (bool pieces : {false, true})
      for (bool plain : {true, false}) ok &= film(argv[1], plain, pieces);
    return !ok;
  }
  if (!strcmp(argv[2], "still")) return !(int(still(argv[1], false, true)) & int(still(argv[1], true, true)) & int(still(argv[1], false, false)));
  if (!strcmp(argv[2], "flips") && argc > 3) return !(int(flips(argv[1], argv[3], false)) & int(flips(argv[1], argv[3], true)));
  if (!strcmp(argv[2], "small")) return !small(argv[1], argc > 3 ? atoi(argv[3]) : 200);
  if (!strcmp(argv[2], "stuck")) return !(int(stuck(argv[1], true, argc > 3)) & int(stuck(argv[1], false, argc > 3)));
  // Name a case to run it alone, so several displays can share the work.
  struct Case { double rate; int hz; How how = Woken; };
  const Case cases[] = {{60, 60}, {61, 60}, {30, 60}, {75, 60}, {120, 60}, {144, 60}, {120, 120}, {60, 60, Early}, {60, 60, Bare}, {60, 60, Switching}, {60, 60, Silent}};
  bool ok = true;
  for (int i = 0; i < int(std::size(cases)); ++i)
    if (argc < 4 || strchr(argv[3], 'a' + i)) ok &= wake(argv[1], cases[i].rate, cases[i].hz, cases[i].how);
  return !ok;
}
