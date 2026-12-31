#include "card.h"
#include "note.h"
#include <atomic>
#include <chrono>
#include <functional>
#ifdef __x86_64__
#include <immintrin.h>
#endif
#include <mutex>
#include <poll.h>
#include <pthread.h>
#include <thread>
#include <utility>

// A few threads that share out the rows of a picture. Woken for each one, but
// nobody waits for them: on a busy machine a thread can wake long after the
// others have done all the rows.
struct Crew {
  static constexpr int size = 4; // with the caller
  std::function<void(unsigned)> job;
  // Rows still to take, below 1 when none. Only who takes a row may touch the
  // job, and run stays until every row taken is done, so a late thread is harmless.
  std::atomic<int> rows = 0, left = 0;
  std::atomic<unsigned> round = 0;
  std::atomic<bool> stop = false;
  std::array<std::jthread, size - 1> threads; // joined first, after the destructor wakes them

  Crew() {
    for (auto &t : threads)
      t = std::jthread([this] {
        pthread_setname_np(pthread_self(), "laminar-compare");
        for (unsigned seen = 0;; work()) {
          round.wait(seen);
          seen = round; // before stop, or the last round could be waited out
          if (stop) return;
        }
      });
  }
  ~Crew() {
    stop = true;
    ++round;
    round.notify_all();
  }
  void work() {
    for (int i; (i = --rows) >= 0;) {
      job(i);
      if (!--left) left.notify_one();
    }
  }
  // Calls f(0) to f(n - 1), each once, and returns when all are done.
  void run(unsigned n, std::function<void(unsigned)> f) {
    job = std::move(f), left = n, rows = n;
    ++round;
    round.notify_all();
    work();
    for (int n; (n = left);) left.wait(n);
  }
};

struct Slot {
  XShmSegmentInfo shm{};
  Display *d = nullptr;
  XImage *im = nullptr;
  uint64_t stamp = 0;
  bool ready = false, pinned = false;
  // The 64-pixel squares that differ from the picture captured at since.
  uint64_t since = 0;
  std::vector<uint32_t> changed;
  uint64_t drawn = 0; // when the X server first reported it, or 0
  unsigned looks = 0; // copies of the screen until this one
  std::vector<uint32_t> behind; // squares published since this picture. Only for the capture's thread

  bool prepare(Display *display, unsigned w, unsigned h) {
    behind.assign(((w + 63) / 64) * ((h + 63) / 64), 1);
    d = display;
    im = XShmCreateImage(d, DefaultVisual(d, 0), 24, ZPixmap, nullptr, &shm, w, h);
    if (!im || im->bits_per_pixel != 32 || im->bytes_per_line != int(4 * w) ||
        im->red_mask != 0xff0000 || im->blue_mask != 255)
      return false;
    // The person's own, so that nobody else with an account here reads the screen. Only an X
    // server of another user, such as a container's, can't attach that.
    for (int mode : {0600, 0666})
      if ((ready = attach(size_t(w) * h * 4, mode))) break;
    if (ready && cuda) pinned = !CU(cuMemHostRegister_v2)(im->data, size_t(w) * h * 4, 0);
    return ready;
  }
  bool attach(size_t size, int mode) {
    shm.shmid = shmget(IPC_PRIVATE, size, IPC_CREAT | mode);
    if (shm.shmid < 0) return false;
    auto at = shmat(shm.shmid, nullptr, 0);
    bool ok = at != reinterpret_cast<void *>(-1);
    if (ok) {
      im->data = shm.shmaddr = static_cast<char *>(at);
      // The handler is the whole program's: only an error of this connection counts.
      static std::atomic<Display *> ours;
      static std::atomic<bool> refused;
      static std::atomic<XErrorHandler> before;
      XSync(d, False);
      ours = d, refused = false;
      before = XSetErrorHandler([](Display *from, XErrorEvent *e) {
        if (from == ours) return refused = true, 0;
        auto other = before.load();
        return other ? other(from, e) : 0;
      });
      ok = XShmAttach(d, &shm);
      XSync(d, False);
      XSetErrorHandler(before);
      if (refused) ok = false;
      if (!ok) shmdt(at), im->data = nullptr;
    }
    shmctl(shm.shmid, IPC_RMID, nullptr); // it goes once both have let go
    return ok;
  }
  ~Slot() {
    if (pinned) CU(cuMemHostUnregister)(im->data);
    if (ready) XShmDetach(d, &shm);
    if (im) {
      if (im->data) shmdt(im->data);
      im->data = nullptr;
      XDestroyImage(im);
    }
  }
  bool capture(uint64_t now) {
    stamp = now;
    // The pointer travels separately as a sprite (cursor.h).
    return XShmGetImage(d, DefaultRootWindow(d), im, place.x, place.y, AllPlanes);
  }
  uint32_t *pixels() const { return reinterpret_cast<uint32_t *>(im->data); }
};

// One pass over a captured picture: make it opaque, fetching it first where the card
// left it in a place of its own, and mark each 64-pixel square that differs from the
// picture last published and from the one the encoder owns.
struct Compare {
  Crew crew;
  std::vector<uint32_t> last, front;
  bool failed = false; // the card didn't answer

  // Whether anything differs from the last publication.
  bool operator()(const Slot &now, const Slot &published, const Slot &owned, const uint32_t *upward = nullptr) {
    unsigned w = now.im->width, h = now.im->height, across = (w + 63) / 64, down = (h + 63) / 64;
    last.assign(across * down, 0);
    front.assign(across * down, 0);
    auto go = line;
#ifdef __x86_64__
    // Each row of ours begins at a multiple of 32 bytes, as the first is at the start of a page.
    if (upward && w % 8 == 0 && __builtin_cpu_supports("avx2")) go = past;
#endif
    crew.run(down, [&](unsigned row) {
      for (unsigned y = row * 64; y < std::min(h, row * 64 + 64); ++y)
        go(upward ? upward - size_t(y) * w : now.pixels() + size_t(y) * w, now.pixels() + size_t(y) * w,
           published.pixels() + size_t(y) * w, owned.pixels() + size_t(y) * w, w, &last[row * across], &front[row * across]);
    });
    return changed();
  }
  // The same where the card has found the squares that differ from the last publication. The rest
  // is already in `now` or in that one. False too if the card doesn't answer.
  bool operator()(Slot &now, const Slot &published, const Slot &owned, Card &card, const uint32_t *differ) {
    unsigned w = now.im->width, h = now.im->height, across = (w + 63) / 64, down = (h + 63) / 64;
    failed = false;
    last.assign(differ, differ + across * down);
    front = last;
    if (!changed()) return false;
    parts.clear();
    for (unsigned i = 0; i < last.size(); ++i) {
      front[i] |= owned.behind[i];
      if (!last[i]) continue;
      unsigned x = i % across * 64, y = i / across * 64;
      if (!parts.empty() && parts.back().y == y && parts.back().x + parts.back().w == x) parts.back().w += std::min(w - x, 64u);
      else parts.push_back({x, y, std::min(w - x, 64u), std::min(h - y, 64u), 0});
    }
    auto from = card.parts(parts);
    if (!from) return failed = true, last.assign(last.size(), 0), false;
    crew.run(down, [&](unsigned row) {
      for (unsigned i = row * across; i < (row + 1) * across; ++i)
        for (unsigned y = row * 64, x = i % across * 64; now.behind[i] && !last[i] && y < std::min(h, row * 64 + 64); ++y)
          std::copy_n(published.pixels() + size_t(y) * w + x, std::min(w - x, 64u), now.pixels() + size_t(y) * w + x);
    });
    for (auto &p : parts)
      for (unsigned y = 0; y < p.h; ++y) {
        auto to = now.pixels() + size_t(p.y + y) * w + p.x;
        auto row = from + p.at + size_t(p.h - 1 - y) * p.w;
        for (unsigned x = 0; x < p.w; ++x) to[x] = row[x] | 0xff000000;
      }
    return true;
  }

private:
  std::vector<Card::Part> parts;
  bool changed() const { return std::any_of(last.begin(), last.end(), [](auto n) { return n; }); }
#ifdef __x86_64__
  // The same for a picture that the card left in a place of its own, without using up the
  // processor's cache. A game shares that, and one that a core limits ran 7% slower.
  [[gnu::target("avx2")]]
  static uint32_t differs(const __m256i *v, const uint32_t *other, unsigned n) {
    auto a = _mm256_setzero_si256();
    for (unsigned i = 0; i < n; ++i) a = _mm256_or_si256(a, _mm256_xor_si256(v[i], _mm256_loadu_si256(reinterpret_cast<const __m256i *>(other) + i)));
    return !_mm256_testz_si256(a, a);
  }
  [[gnu::target("avx2")]]
  static void past(const uint32_t *from, uint32_t *now, const uint32_t *published, const uint32_t *owned, unsigned w,
                   uint32_t *last, uint32_t *front) {
    auto opaque = _mm256_set1_epi32(0xff000000);
    for (unsigned x = 0; x < w; x += 64, ++last, ++front) {
      __m256i v[8];
      unsigned n = std::min(w - x, 64u) / 8;
      for (int i = 0; i < 4; ++i) _mm_prefetch(reinterpret_cast<const char *>(from + x + 256 + 16 * i), _MM_HINT_NTA);
      for (unsigned i = 0; i < n; ++i) v[i] = _mm256_or_si256(_mm256_loadu_si256(reinterpret_cast<const __m256i *>(from + x) + i), opaque);
      if (!*last) *last = differs(v, published + x, n);
      if (published == owned) *front |= *last;
      else if (!*front) *front = differs(v, owned + x, n);
      for (unsigned i = 0; i < n; ++i) _mm256_stream_si256(reinterpret_cast<__m256i *>(now + x) + i, v[i]);
    }
    _mm_sfence(); // before anybody hears that the row is done
  }
#endif
#ifdef __x86_64__
  [[gnu::target_clones("avx2", "default")]]
#endif
  static void line(const uint32_t *from, uint32_t *now, const uint32_t *published, const uint32_t *owned, unsigned w,
                   uint32_t *last, uint32_t *front) {
    for (unsigned x = 0; x < w; x += 64, ++last, ++front) {
      unsigned n = std::min(w - x, 64u);
      uint32_t a = 0, b = 0;
      for (unsigned i = x; i < x + n; ++i) now[i] = from[i] | 0xff000000;
      // A square known to differ needs no more reading.
      if (!*last)
        for (unsigned i = x; i < x + n; ++i) a |= now[i] ^ published[i];
      if (published == owned) b = *last | a;
      else if (!*front)
        for (unsigned i = x; i < x + n; ++i) b |= now[i] ^ owned[i];
      *last |= a;
      *front |= b;
    }
  }
};

extern "C" {
Bool XDamageQueryExtension(Display *, int *, int *);
XID XDamageCreate(Display *, Drawable, int);
void XDamageSubtract(Display *, XID, XID, XID);
}
// Hears from the X server when something is drawn, so nobody has to keep looking.
// It reports a full-screen game's picture once the card has finished it.
struct Drawn {
  static inline void *lib = dlopen("libXdamage.so.1", RTLD_NOW);
#define XDAMAGE(name) reinterpret_cast<decltype(&name)>(dlsym(lib, #name))
  Display *d;
  XID damage = 0;
  int type = 0;
  Atom compositor;
  uint64_t at = 0;   // the first report since the last clear, or 0
  bool more = false; // and another after rearm

  explicit Drawn(Display *display) : d(display), compositor(XInternAtom(d, ("_NET_WM_CM_S" + std::to_string(DefaultScreen(d))).c_str(), False)) {
    int error;
    if (lib && XDAMAGE(XDamageQueryExtension)(d, &type, &error))
      damage = XDAMAGE(XDamageCreate)(d, DefaultRootWindow(d), 3); // once, until cleared
  }
  // Without a compositor a window is cleared and then drawn on the screen itself,
  // and the first report would show it half drawn every time. Asked for each
  // picture, since a compositor can come and go.
  bool composited() { return damage && XGetSelectionOwner(d, compositor); }
  // Wait for a report, if there is none yet. False when the time is up.
  bool wait(std::chrono::nanoseconds time) {
    collect();
    if (at || time.count() <= 0) return at;
    pollfd p{ConnectionNumber(d), POLLIN, 0};
    timespec t{time.count() / 1000000000, time.count() % 1000000000};
    if (ppoll(&p, 1, &t, nullptr) > 0) collect();
    return at;
  }
  // Before a capture on the same connection, so nothing drawn between is lost.
  // Gives the first report there was, or 0.
  uint64_t clear() {
    collect();
    rearm();
    more = false;
    return std::exchange(at, 0);
  }
  // Notice a second report too.
  void rearm() {
    if (damage) XDAMAGE(XDamageSubtract)(d, damage, 0, 0), XFlush(d);
  }
#undef XDAMAGE

private:
  void collect() {
    for (XEvent e; XPending(d);) {
      XNextEvent(d, &e);
      if (e.type != type) continue;
      if (at) more = true;
      else at = live_clock();
    }
  }
};

// A few rows of the screen, read in a fraction of the time a whole picture takes.
// On a graphics card a picture can be there up to 15 ms after its report. During
// motion these rows say when, so the whole picture is copied once, and at once.
struct Strip {
  using Clock = std::chrono::steady_clock;
  static constexpr unsigned rows = 16;
  std::array<Slot, 2> slots;
  Card *card = nullptr;           // where it reads the screen, once that is
  bool trusted = false;           // proven right (Look)
  unsigned y = 0;
  int sure = 0;                   // pictures in a row, close together, that changed these rows
  uint64_t stamp = 0;             // of the last of them
  std::array<uint64_t, 8> came{}; // when the last ones appeared
  unsigned count = 0;
  uint64_t report = 0;            // the last one
  uint64_t owed = 0;              // the first whose picture the screen was not yet copied for
  bool tried = false;             // a copy for it came too early or in vain
  uint64_t late = 0;              // how long pictures take from their report, at most, lately
  uint64_t early = 0;             // and at least
#ifdef CARD_TEST
  std::atomic<unsigned> reads = 0, again = 0, whole = 0; // the second counts whole pictures looked at twice, the third all
#endif

  static bool differs(const Slot &a, unsigned at, const Slot &b, unsigned bt) {
    size_t w = a.im->width;
    return memcmp(a.pixels() + at * w, b.pixels() + bt * w, rows * 4 * w);
  }
  // Read these rows. The alpha byte is not theirs to say.
  Slot *read() {
#ifdef CARD_TEST
    ++reads;
#endif
    auto &now = slots[count % 2];
    auto px = now.pixels();
    unsigned w = now.im->width;
    if (auto from = card && trusted ? card->read(y, rows) : nullptr)
      for (unsigned i = 0; i < rows; ++i) memcpy(px + i * w, from - i * w, 4 * w);
    else if (!XShmGetImage(now.d, DefaultRootWindow(now.d), now.im, place.x, place.y + y, AllPlanes)) return nullptr;
    for (size_t i = 0; i < size_t(rows) * w; ++i) px[i] |= 0xff000000;
    return &now;
  }
  bool moved(const Slot &last) {
    auto now = read();
    return now && differs(*now, 0, last, y);
  }
  enum Seen { New, Elsewhere, Nothing };
  // Wait for a new picture in these rows, or until a report without one is due: that
  // was a change elsewhere. Pictures may come close together if they don't on average.
  // Each look costs the card and the X server some of a game's time, so there are few
  // until shortly before a picture usually follows its report.
  Seen wait(const Slot &last, Drawn &drawn, Clock::time_point soon, Clock::time_point next, std::chrono::nanoseconds step) {
    using namespace std::chrono;
    bool fresh = false, due = owed; // the last report's picture has not come yet
    bool slept = false;             // so long that a picture found now can have come well before
    for (auto end = Clock::now() + 60ms;;) {
      auto &before = slots[~count & 1];
      auto now = read();
      if (!now) return Elsewhere;
      // On the same connection, so the report of what these rows show is here.
      auto collect = [&] {
        report = drawn.clear();
        if (!owed) owed = report;
        tried = false, due = true;
      };
      if (drawn.wait(0ns)) collect();
      auto at = live_clock();
      // Half a picture and its rest are one.
      if (fresh ? at - came[(count - 1) % came.size()] > 3'000'000 && differs(*now, 0, before, 0) : differs(*now, 0, last, y)) {
        came[count++ % came.size()] = at;
        if (due) {
          uint64_t took = std::min<uint64_t>(at - report, step.count());
          if (!fresh) late = std::max(took, late - late / 8);
          early = slept ? std::min(took, early) / 2 : std::min(took, early + 250'000);
        }
        fresh = true, due = false;
      }
      auto time = Clock::now(), until = slower(fresh ? step : step * 3 / 2) ? std::min(soon, next) : next;
      if (time >= until) {
        if (fresh) return New;
        uint64_t most = step.count();
        if (owed && at >= (tried ? report + most * 5 / 4 : std::min(report + std::max<uint64_t>(late * 5 / 4, 1'000'000), owed + 2 * most))) return Elsewhere;
      }
      if (!fresh && time > end) return Nothing;
      // Now and then a picture comes before its report.
      nanoseconds left = until > time ? until - time : 4ms;
      if (!due) {
        if (drawn.wait(std::min<nanoseconds>(left, 4ms))) collect();
        left -= Clock::now() - time;
      }
      nanoseconds rest = 500us;
      if (due) std::this_thread::sleep_for(rest = std::clamp<nanoseconds>(nanoseconds(int64_t(report + early - live_clock())) - 500us, 500us, std::max<nanoseconds>(left, 500us)));
      slept = rest > 500us;
    }
  }
  // After a copy of the whole screen. One that found nothing gets a second, as
  // late as a picture can come.
  void looked(uint64_t stamp, bool found, std::chrono::nanoseconds step) {
    bool early = stamp + 1'000'000 < report + late;
    bool vain = !found && !tried && stamp < report + step.count();
    tried = !early && vain;
    owed = early || vain ? report : 0;
  }
  // Whether the last pictures came no faster than this, on average.
  bool slower(std::chrono::nanoseconds step) const {
    return count >= came.size() && came[(count - 1) % came.size()] - came[count % came.size()] >= uint64_t(step.count()) * (came.size() - 1) * 9 / 10;
  }
  // After a new picture. Rows that stay as they are for a while are given up for some that changed.
  void learn(const Slot &now, const Slot &last, const std::vector<uint32_t> &changed) {
    bool recent = now.stamp - stamp < 60'000'000;
    if (differs(now, y, last, y)) {
      sure = recent ? std::min(sure + 1, 3) : 0;
      stamp = now.stamp;
    } else if (!recent) {
      sure = 0;
      unsigned across = (now.im->width + 63) / 64, best = 0, most = 0;
      for (unsigned row = 0; row < changed.size() / across; ++row) {
        unsigned n = std::count_if(&changed[row * across], &changed[row * across] + across, [](auto c) { return c; });
        if (n > most) most = n, best = row;
      }
      // A window can begin or end within these 64 rows. Take 16 that did change.
      for (unsigned at : {24, 0, 16, 32, 48}) {
        y = std::min(best * 64 + at, now.im->height - rows);
        if (differs(now, y, last, y)) break;
      }
    }
  }
};

// The whole screen read by the card (card.h), as long as the X server confirms it. Before each
// picture the X server reads a few rows that lately moved. It answers after all it has drawn
// itself, so the card's reading is no older, and where those rows moved they prove the card right.
struct Look {
  Card card;
  std::array<Slot, 2> rows;
  int proofs = 0;     // moving rows in a row on which both agreed. Until there are enough the X server reads
  int doubts = 0;     // times they disagreed since the last proof, or the card had missed something
  uint64_t moved = 0; // when the last change was found
  bool still = false; // for so long that the X server is to look once
  bool pointer = false; // the X server draws the pointer itself, and the card's reading shows it
  uint64_t pointed = 0; // when that was looked at
  int without = 0;      // looks since then that didn't show it
  unsigned turns = 0;   // between the two readers, in this session
  bool asked = false, sure = false; // the X server read this picture; and this one or one like it
  bool calm = false;                // little of the screen changed last time
  bool kept = false;                // the picture is on the card too
  unsigned top = 0;                 // rows read once more after a copy: the first of what moved last time
  const uint32_t *differ = nullptr; // where the card found it to differ from the last. Then nothing else was fetched
  static constexpr int enough = 8;
  static constexpr uint64_t rest = 300'000'000; // slow games have pauses too

  bool open(Display *d, unsigned w, unsigned h) {
    return card.open(d, w, h) && rows[0].prepare(d, w, Strip::rows) && rows[1].prepare(d, w, Strip::rows);
  }
  ~Look() {
    if (turns > 10) note("Screen read by the card and the X server in turns, %u changes\n", turns);
  }
  void say(const char *what) {
    if (++turns <= 10) note("%s\n", what);
  }
  void close(const char *what) {
    say(what);
    card.close(), proofs = 0;
  }
  bool proven() const { return proofs >= enough && !pointer; }
  static bool same(const Slot &a, const uint32_t *b, long next) {
    uint32_t wrong = 0;
    unsigned w = a.im->width;
    for (unsigned y = 0; y < Strip::rows; ++y, b += next)
      for (unsigned x = 0; x < w; ++x) wrong |= (a.pixels()[size_t(y) * w + x] ^ b[x]) << 8;
    return !wrong;
  }
  static bool ask(Slot &to, unsigned y) { return XShmGetImage(to.d, DefaultRootWindow(to.d), to.im, place.x, place.y + y, AllPlanes); }
  // Rows as the card reads them, or the whole screen for them, that the X server saw just before.
  // Null: it saw something else, and `agree` says whether that is certain.
  enum Agree { Yes, No, Moving };
  const uint32_t *match(unsigned y, bool whole, unsigned h, Agree &agree, const Slot *&seen) {
    auto now = &rows[0], later = &rows[1];
    unsigned w = now->im->width;
    agree = Moving;
    if (!ask(*now, y)) return nullptr;
    // They can move while they are read. Then again, from what the X server saw last.
    for (int tries = 0; tries < 4; ++tries, std::swap(now, later)) {
      auto read = kept ? card.look(y, Strip::rows) : whole ? card.read(0, h) : card.read(y, Strip::rows);
      if (!read) return close("Screen read by the X server: the card didn't answer"), nullptr;
      seen = now;
      if (same(*now, whole && !kept ? read - size_t(y) * w : read, -long(w))) return agree = Yes, read;
      if (!ask(*later, y)) return nullptr;
      if (same(*now, later->pixels(), w)) return agree = No, nullptr;
    }
    return nullptr;
  }
  // The card can't show a very large pointer or one on a turned screen. Then the X server draws
  // it into the screen, and takes it out again only for its own reading.
  void find_pointer(unsigned h) {
    Window root, child;
    int x, y, left, top;
    unsigned keys;
    auto d = rows[0].d;
    if (!XQueryPointer(d, DefaultRootWindow(d), &root, &child, &x, &y, &left, &top, &keys)) return;
    Agree agree;
    const Slot *seen;
    match(std::clamp(y - place.y - int(Strip::rows) / 2, 0, int(h - Strip::rows)), false, h, agree, seen);
    // Just after the X server's reading the pointer can be missing in the card's too. Beside a
    // full card that is so every time, and such a pointer then stays in the picture.
    if (agree == Moving) return;
    if (agree == Yes && (!pointer || ++without < 8)) return;
    without = 0;
    if (pointer == (agree == No)) return;
    pointer = !pointer;
    say(pointer ? "Screen read by the X server: it draws the pointer" : "The X server no longer draws the pointer");
  }
  // The card's reading of these rows, or of the whole screen once it is trusted, or null.
  const uint32_t *confirmed(unsigned y, unsigned h, const Slot &last) {
    Agree agree;
    const Slot *seen;
    unsigned w = last.im->width;
    auto read = match(y, proven(), h, agree, seen);
    if (!read) return card ? doubt() : void(), nullptr;
    // The rows moved, and the card saw it.
    if (last.stamp && !same(*seen, last.pixels() + size_t(y) * w, w)) {
      if (++proofs == enough) say("Screen read by the card");
      doubts = 0;
    }
    if (!kept) return read;
    differ = card.changed();
    size_t squares = 0, pieces = 0, across = (w + 63) / 64;
    for (size_t i = 0; differ && i < last.changed.size(); ++i)
      if (differ[i]) ++squares, pieces += !(i % across && differ[i - 1]);
    // Each piece is fetched by itself. Many of them take longer than everything.
    if (differ && squares <= last.changed.size() / 4 && pieces <= 32) return read;
    differ = nullptr;
    return card.all();
  }
  // Reads the screen into back, or leaves it at from, upside down (Compare). y: rows that moved in last.
  // A film's pictures are all fetched, however small it is: that takes a card at work 1 ms, and no comparison.
  bool operator()(Slot &back, const Slot &last, unsigned y, uint64_t stamp, bool film, const uint32_t *&from) {
    from = nullptr, differ = nullptr, kept = false;
    still = stamp - moved > rest;
    if (card && stamp - pointed > 250'000'000) pointed = stamp, find_pointer(back.im->height);
    // Once the screen stands still the X server says whether that was right.
    if (card && (sure || !still)) {
      bool whole = proven();
      kept = whole && calm && !film && card.quick();
      auto read = confirmed(y, back.im->height, last);
      if (whole && !differ) from = read;
      kept &= from || differ;
    }
    asked = !from && !differ;
    // It writes all of the slot, and a second look can still be compared on the card.
    if (asked) std::fill(back.behind.begin(), back.behind.end(), 1);
    back.stamp = stamp;
    return !asked || back.capture(stamp);
  }
  // Whether the top rows had moved on when the copy was done: then those below are of the next
  // picture. The X server says so, as a second reading by a full card waits for a turn of its
  // own (24 ms). One kept on the card isn't asked for: that copy takes far less time.
  bool passed(Strip &strip, const Slot &back, const uint32_t *from) const {
    long w = back.im->width;
    if (kept || differ || !ask(strip.slots[0], top)) return false;
    return !same(strip.slots[0], from ? from - top * w : back.pixels() + top * w, from ? -w : w);
  }
  void begins(const Slot &now, const Slot &last, const std::vector<uint32_t> &changed) {
    size_t across = (now.im->width + 63) / 64, most = 0, row = 0;
    std::vector<size_t> n(changed.size() / across);
    for (size_t i = 0; i < changed.size(); ++i) most = std::max(most, n[i / across] += !!changed[i]);
    while (n[row] * 2 < most) ++row; // not a clock above a game
    for (unsigned at : {0, 16, 32, 48}) {
      top = std::min<unsigned>(row * 64 + at, now.im->height - Strip::rows);
      if (Strip::differs(now, top, last, top)) break;
    }
  }
  void found(bool changed, uint64_t stamp, const std::vector<uint32_t> &squares) {
    if (changed) calm = size_t(std::count_if(squares.begin(), squares.end(), [](auto n) { return n; })) <= squares.size() / 4;
    if (kept || changed) card.keep(kept);
    // Drawn just now, or the card had missed it.
    if (changed && asked && still && proven()) doubt();
    sure = asked || (sure && !changed);
    if (changed) moved = stamp;
  }

private:
  void doubt() {
    if (!proven()) {
      proofs = 0;
    } else if (++doubts >= 4) {
      say("Screen read by the X server: the card shows something else");
      proofs = doubts = 0; // to be proven once more
    }
  }
};

// The worker, mailbox and serial encoder each own one slot. Publication
// replaces an unread frame without ever changing the encoder's source. The
// engine reads the encoder's slot too, in place of a copy, until it has taken
// the next one. So the slot before stays out of the mailbox for that long.
struct Capture {
  // A connection of its own, so a slow capture never holds up the keyboard or pointer.
  std::unique_ptr<Display, decltype(&XCloseDisplay)> display{nullptr, XCloseDisplay};
  std::array<Slot, 4> slots;
  Strip strip;
  Slot *front = &slots[0], *mail = &slots[1], *spare = &slots[3];
  std::mutex mutex;
  bool fresh = false, failed = false;
  std::jthread worker; // joined before destroying any slot

  bool prepare(Display *d, unsigned w, unsigned h) {
    display.reset(XOpenDisplay(DisplayString(d)));
    if (!display) return false;
    for (auto &slot : slots)
      if (!slot.prepare(display.get(), w, h)) return false;
    for (auto &slot : strip.slots)
      if (h < strip.rows || !slot.prepare(display.get(), w, strip.rows)) return false;
    auto pins = std::count_if(slots.begin(), slots.end(), [](auto &s) { return s.pinned; });
    if (cuda) note("CUDA MIT-SHM pinned %ld/4\n", pins);
    return true;
  }
  void start(int hz) {
    worker = std::jthread([this, hz](std::stop_token stop) {
      pthread_setname_np(pthread_self(), "laminar-capture");
      using namespace std::chrono;
      auto step = nanoseconds(1000000000 / hz);
      auto next = steady_clock::now(), soon = next;
      auto back = &slots[2], last = &slots[0];
      Compare compare;
      Drawn drawn(display.get());
      Look look;
      if (!look.open(display.get(), back->im->width, back->im->height)) look.close("Screen read by the X server");
      strip.card = &look.card;
      const uint32_t *from = nullptr;
      // Look when something is drawn. Without a report look now and then, and if
      // that finds a change whose report doesn't follow within a period, keep to a
      // timer until 60 reports in a row prove right.
      // Without a compositor keep to the timer too.
      int proof = drawn.damage ? 60 : 0, moving = 0, again = 0;
      bool early = false;    // the last picture was seen before its report
      bool useful = true;    // the last report led to a new picture
      bool blind = !drawn.damage; // the timer found a change that no report came for
      bool owed = false;     // the last change had none yet
      uint64_t reported = 0; // a report whose picture has not shown up yet
      uint64_t aside = 0;    // when the timer last moved out of a program's way
      uint64_t before = 0;   // the report of the picture before
      unsigned looks = 0;    // since the last new picture
      int steady = 0;        // up while pictures come one at a time, no faster than hz
      while (!stop.stop_requested()) {
        bool timer = proof < 60 || !drawn.composited();
        bool watch = !timer && strip.sure >= 3;
        // Nor does the timer read a still screen 60 times a second. After a report it waits
        // a third of a period, as the first one can come when a window is only half drawn.
        if (timer && !blind && !reported && last->stamp && live_clock() - look.moved > Look::rest) {
          drawn.wait(100ms);
          next = std::max(next, steady_clock::now() + step / 3);
        }
        bool due = std::exchange(early, false);
        if (!timer && !again && last->stamp && !watch && !drawn.wait(reported || due ? step : 100ms) && due) proof = 0;
        auto seen = watch ? strip.wait(*last, drawn, soon, next, step) : Strip::Elsewhere;
        if (seen == Strip::Nothing) strip.sure = 0; // and one last look at everything
        if (!watch) {
          if (!timer && drawn.at && next > steady_clock::now()) drawn.rearm();
          std::this_thread::sleep_until(next);
        }
        drawn.wait(0ns);
        bool alone = !drawn.more;
        auto at = drawn.clear();
        // Some full-screen games are shown without a report. Another program's can come just then,
        // so this counts for each change, not only the first after a rest.
        if (std::exchange(owed, false) && !at) blind = true;
        if (at) reported = strip.report = at;
        else if (watch) reported = strip.report;
        Slot *owned;
        {
          std::lock_guard lock(mutex);
          owned = front;
        }
        auto now = steady_clock::now();
        auto stamp = live_clock();
        bool copied = look(*back, *last, strip.y, stamp, watch, from);
        // A picture that came during the copy left half of itself there. Without a compositor one
        // can come during every copy, so the next ones then begin as this second one does. Not
        // each time: a program that draws without a limit comes at any moment, and is met anyway.
        bool passed = copied && timer && look.passed(strip, *back, from);
        // Nor after a slow look, as the first after a rest is (20 ms): when it came is anybody's guess.
        if (passed && stamp - aside > 500'000'000 && live_clock() - stamp < uint64_t(step.count()) / 3) next = steady_clock::now(), aside = stamp;
        if (passed || (copied && watch && seen == Strip::Elsewhere && strip.moved(*last))) {
#ifdef CARD_TEST
          ++strip.again;
#endif
          ++looks, copied = look(*back, *last, strip.y, stamp = live_clock(), watch, from);
        }
        ++looks;
#ifdef CARD_TEST
        ++strip.whole;
#endif
        if (!copied) {
          std::lock_guard lock(mutex);
          failed = true;
          return;
        }
        if (stamp - reported > 50'000'000) reported = 0;
        // The previous publication is still read-only (front or mail).
        // Never upload duplicate X frames.
        bool changed = (look.differ ? compare(*back, *last, *owned, look.card, look.differ) : compare(*back, *last, *owned, from)) || !last->stamp;
        if (std::exchange(compare.failed, false)) look.close("Screen read by the X server: the card didn't answer");
        owed = timer && changed && !reported;
        look.found(changed, stamp, compare.last);
        if (changed || !look.differ) back->behind.assign(compare.last.size(), 0);
        for (auto &slot : slots)
          for (size_t i = 0; changed && &slot != back && i < slot.behind.size(); ++i) slot.behind[i] |= compare.last[i];
        strip.trusted = look.proven();
        strip.looked(stamp, changed, step);
        if (timer) {
          // If our clock caught the renderer just before its swap, sample
          // again half a period later.
          next += !changed && moving >= 3 ? step / 2 : step;
          now = steady_clock::now();
          if (now > next + step / 2) next += ((now - next) / step + 1) * step;
        } else if (changed) {
          // Hold a source that draws faster than the rate to a grid, with half a
          // period of slack. On that grid one late picture would leave a source
          // at the rate waiting for ever, so that one is timed from its own last.
          bool slow = !watch && alone && reported && reported - before >= uint64_t(step.count()) * 9 / 10;
          steady = slow ? std::min(steady + 1, 16) : std::max(steady - 6, 0);
          soon = now + step / 4;
          next = std::clamp(next + step, now + step / 2, now + step);
          if (steady >= 8) next = now - nanoseconds(stamp - reported) + step * 9 / 10;
          before = reported;
          again = 0;
        } else if (watch && seen != Strip::Nothing) {
          reported = 0; // redrawn as it was, or still to come
        } else if (reported && useful && stamp - reported < uint64_t(step.count()) * 3 / 4) {
          // With vertical sync the report comes before the flip.
          next = now + (again++ ? 4ms : 1ms);
        } else {
          if (reported) next = now + step, useful = false; // redrawn as it was
          again = 0;
        }
        moving = changed ? std::min(moving + 1, 3) : 0;
        if (!changed) continue;
        if (last->stamp) strip.learn(*back, *last, compare.last), look.begins(*back, *last, compare.last);
        // After motion the last look can find what was reported long before.
        bool known = reported || !last->stamp || seen == Strip::Nothing;
        early = !known && !timer && !watch;
        if (!early) proof = drawn.damage && known ? std::min(proof + 1, 60) : 0;
        useful = true;
        std::lock_guard lock(mutex);
        // If the encoder took the last publication meanwhile, the engine will
        // have seen that one. Nothing newer can reach it before this does.
        back->changed = front == owned ? compare.front : compare.last;
        back->since = front->stamp;
        back->drawn = std::exchange(reported, 0);
        back->looks = std::exchange(looks, 0);
        last = back;
        std::swap(back, mail);
        fresh = true;
      }
    });
  }
  bool poll(Video &video, Live *live) {
    {
      std::lock_guard lock(mutex);
      if (!fresh || failed) return !failed;
      if (!video.wait()) return false;
      // Mailbox to front, spare to mailbox. The front of before is the engine's
      // until live_frame_lent returns, and spare from then on.
      std::swap(front, mail);
      std::swap(mail, spare);
      fresh = false;
    }
    video.image = front->im;
    live_drawn(live, front->stamp, front->drawn, front->looks);
    // If submit fails, the engine still reads the picture in spare, which the next poll
    // would hand to the worker. So a failed poll has to end the session, as it does.
    bool ok = video.submit(front->pinned) &&
              live_frame_lent(live, reinterpret_cast<uint8_t *>(front->im->data), front->im->bytes_per_line,
                              front->stamp, front->since, front->changed.data()) > 0;
    if (video.restarts) {
      live_event(live, 1);
      video.restarts = 0;
    }
    return ok;
  }
};
