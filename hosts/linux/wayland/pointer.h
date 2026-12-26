// The pointer's picture and place, apart from the screen's, as in ../cursor.h.
#pragma once
#include "shot.h"
#include "note.h"
#include <algorithm>

// What the viewer hears of the pointer, whichever way the desktop shows it.
struct Teller {
  int logged = -1;
  bool hidden = false;
  template<class H> void check(Live *live, H &hand, bool here, int x, int y) {
    hand.hold.observe(here && hidden, x, y, hand.width, hand.height);
    if (logged > 0 && (logged == 2) != hand.hold.locked)
      picture(live, {}, 0, 0, 0, 0, hand.w, hand.h, hand.hold.locked);
  }
  // The place in dots of the picture. Not while it is on another monitor.
  static void place(Live *live, bool here, double x, double y, unsigned width, unsigned height) {
    if (!here || x < 0 || y < 0 || x >= width || y >= height) live_pointer(live, -1, -1);
    else live_pointer(live, float(x / (width - 1)), float(y / (height - 1)));
  }
  // `lock`: a program holds the pointer. One larger than the engine takes is made smaller.
  void picture(Live *live, std::vector<uint32_t> bgra, unsigned w, unsigned h, int hotX, int hotY, unsigned width, unsigned height, bool lock) {
    unsigned by = (std::max(w, h) + 95) / 96;
    if (by > 1) {
      unsigned nw = w / by, nh = h / by;
      std::vector<uint32_t> small(size_t(nw) * nh);
      for (unsigned y = 0; y < nh; ++y)
        for (unsigned x = 0; x < nw; ++x) {
          unsigned sum[4]{};
          for (unsigned i = 0; i < by * by; ++i) {
            auto p = bgra[size_t(y * by + i / by) * w + x * by + i % by];
            for (int c = 0; c < 4; ++c) sum[c] += p >> 8 * c & 255;
          }
          for (int c = 0; c < 4; ++c) small[size_t(y) * nw + x] |= sum[c] / (by * by) << 8 * c;
        }
      bgra = std::move(small), w = nw, h = nh, hotX /= int(by), hotY /= int(by);
    }
    bool clear = std::none_of(bgra.begin(), bgra.end(), [](uint32_t p) { return p >> 24; });
    Sprite s{w, h, unsigned(std::clamp(hotX, 0, std::max(1, int(w)) - 1)), unsigned(std::clamp(hotY, 0, std::max(1, int(h)) - 1)), width, height};
    hidden = clear;
    lock &= clear;
    if (clear) s.width = s.height = lock ? 1 : 2, s.hot_x = s.hot_y = 0, bgra.assign(s.width * s.height, 0);
    if (live_sprite(live, &s, reinterpret_cast<uint8_t *>(bgra.data())) < 0) return;
    int state = clear ? lock ? 2 : 1 : 0;
    if (state != logged) note("cursor %s\n", lock ? "locked" : clear ? "hidden" : "shown"), logged = state;
  }
};

struct Arrow {
  Desk &desk;
  ext_image_capture_source_v1 *source = nullptr;
  ext_image_copy_capture_cursor_session_v1 *cursor = nullptr;
  std::unique_ptr<Shots> shots;
  wl_output *output = nullptr;
  Shared memory;
  unsigned made = 0;           // for which of the desktop's sizes that memory is
  unsigned w = 0, h = 0;       // of the last picture
  bool here = false;           // on this monitor
  int x = 0, y = 0, hotX = 0, hotY = 0;
  bool fresh = false;
  bool away = false;           // the last picture was none
  Teller teller;

  explicit Arrow(Desk &d) : desk(d) {}
  bool open(Desk::Output &o) {
    output = o.it;
    begin();
    return wl_display_flush(desk.d) >= 0;
  }
  ~Arrow() { finish(); }
  // After the desk's turn: takes a finished picture and asks for the next.
  void look() {
    if (away && here) away = false, finish(), begin(); // now it can be had
    if (shots->over || !shots->settled || away) return;
    if (shots->now == Shots::Ready) {
      fresh = true, w = shots->w, h = shots->h;
      // While the pointer is on another monitor Hyprland gives a black square, and nothing
      // new when it comes here.
      if (std::all_of(memory.data, memory.data + size_t(w) * h, [](uint32_t p) { return p == 0xff000000; })) return shots->end(), fresh = false, away = true, void();
    } else if (shots->now == Shots::Waiting) return;
    if (fresh) return; // until it is told, the next would write over it
    if (made != shots->changes) {
      made = shots->changes;
      if (!shots->w || !shots->h || !shots->has(WL_SHM_FORMAT_ARGB8888) || !memory.make(desk.shm, shots->w, shots->h, WL_SHM_FORMAT_ARGB8888)) return void(shots->over = true);
    }
    shots->ask(memory, shots->w, shots->h);
  }
  void report(Live *live, unsigned width, unsigned height, bool lock) {
    if (fresh && w && h) teller.picture(live, {memory.data, memory.data + size_t(w) * h}, w, h, hotX, hotY, width, height, lock);
    if (std::exchange(fresh, false)) shots->end(), look();
  }

private:
  void begin() {
    source = ext_output_image_capture_source_manager_v1_create_source(desk.sources, output);
    auto pointer = wl_seat_get_pointer(desk.seat);
    cursor = ext_image_copy_capture_manager_v1_create_pointer_cursor_session(desk.capture, source, pointer);
    static const ext_image_copy_capture_cursor_session_v1_listener listen{
        [](void *s, auto *) { me(s).here = true; }, [](void *s, auto *) { me(s).here = false; },
        [](void *s, auto *, int32_t x, int32_t y) { me(s).x = x, me(s).y = y; },
        [](void *s, auto *, int32_t x, int32_t y) { me(s).hotX = x, me(s).hotY = y; }};
    ext_image_copy_capture_cursor_session_v1_add_listener(cursor, &listen, this);
    shots = std::make_unique<Shots>(), made = 0;
    shots->open(ext_image_copy_capture_cursor_session_v1_get_capture_session(cursor));
    wl_pointer_release(pointer);
  }
  void finish() {
    shots.reset();
    if (cursor) ext_image_copy_capture_cursor_session_v1_destroy(cursor);
    if (source) ext_image_capture_source_v1_destroy(source);
    cursor = nullptr, source = nullptr;
  }
  static Arrow &me(void *s) { return *static_cast<Arrow *>(s); }
};
