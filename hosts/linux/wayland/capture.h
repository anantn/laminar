// A monitor's pictures straight from the desktop: Hyprland and others that have
// ext-image-copy-capture-v1.
#pragma once
#include "pages.h"
#include "shot.h"

struct Shown : Pages {
  std::unique_ptr<Desk> desk;
  std::array<Shared, 4> memory;
  ext_image_capture_source_v1 *source = nullptr;
  std::unique_ptr<Shots> shots;
  std::atomic<bool> paint{false};
  std::string id;
  int hz = 60000;
  bool turned = false; // red and blue are swapped

  // Before anything it writes to goes.
  ~Shown() {
    drop();
    shots.reset();
    for (auto &m : memory) m.free();
    if (source) ext_image_capture_source_v1_destroy(source);
  }
  // The monitor called this, or the first. w and h: its size in dots.
  bool open(const std::string &want, unsigned &w, unsigned &h) {
    desk = std::make_unique<Desk>();
    if (auto l = desk->lacks(); !l.empty()) return fprintf(stderr, "This desktop has no %s\n", l.c_str()), false;
    auto o = desk->find(want);
    if (!o) return fprintf(stderr, "No monitor %s\n", want.c_str()), false;
    id = o->id, hz = o->hz;
    source = ext_output_image_capture_source_manager_v1_create_source(desk->sources, o->it);
    session(false);
    for (int i = 0; i < 100 && !shots->settled && !shots->over; ++i)
      if (!desk->turn(20)) return false;
    w = shots->w, h = shots->h;
    return shots->settled && w && h;
  }
  void session(bool cursor) {
    shots = std::make_unique<Shots>();
    shots->open(ext_image_copy_capture_manager_v1_create_session(desk->capture, source,
        cursor ? EXT_IMAGE_COPY_CAPTURE_MANAGER_V1_OPTIONS_PAINT_CURSORS : 0));
  }
  bool prepare() {
    // Use the formats offered for capture. Even a 10-bit output can give 8 bits a colour.
    uint32_t format = 0; // also the number of one of them
    bool known = false;
    for (uint32_t f : {uint32_t(WL_SHM_FORMAT_XRGB8888), uint32_t(WL_SHM_FORMAT_ARGB8888), uint32_t(WL_SHM_FORMAT_XBGR8888), uint32_t(WL_SHM_FORMAT_ABGR8888)})
      if (!known && shots->has(f)) known = true, format = f, turned = f == WL_SHM_FORMAT_XBGR8888 || f == WL_SHM_FORMAT_ABGR8888;
    if (!known) {
      fprintf(stderr, "The monitor's pictures come in a format that Laminar can't read yet:");
      for (auto f : shots->formats) fprintf(stderr, " %.4s", reinterpret_cast<const char *>(&f));
      return fprintf(stderr, "\n"), false;
    }
    unsigned w = shots->w, h = shots->h;
    for (int i = 0; i < 4; ++i) {
      if (!memory[i].make(desk->shm, w, h, format)) return false;
      adopt(i, memory[i].data, w, h);
    }
    note("Screen %s %ux%u at %d Hz from the Wayland desktop, pinned %d\n", id.c_str(), w, h, hz / 1000, int(slots[0].pinned));
    return true;
  }
  void start(int most) {
    worker = std::jthread([this, most](std::stop_token stop) {
      pthread_setname_np(pthread_self(), "laminar-capture");
      using namespace std::chrono;
      auto step = nanoseconds(1'000'000'000 / most);
      bool faster = hz > most * 1100; // a monitor at our own rate needs no holding back
      auto next = steady_clock::now();
      unsigned w = shots->w, h = shots->h;
      int bad = 0;
      bool painted = false;
      while (!stop.stop_requested()) {
        if (faster) std::this_thread::sleep_until(next);
        shots->end();
        while (!shots->over) {
          if (stop.stop_requested()) return;
          // Only a new session can change this. On a still screen the
          // outstanding request might never finish.
          if (bool want = paint.load(); want != painted) session(painted = want);
          if (shots->settled && shots->now == Shots::Idle) shots->ask(memory[back - &slots[0]], w, h);
          if (shots->now == Shots::Ready || shots->now == Shots::Failed) break;
          if (!desk->turn(100)) return fail("The desktop is gone");
          if (shots->settled && (shots->w != w || shots->h != h)) return fail("The screen changed its size");
        }
        if (shots->over) return fail("The desktop ended the capture");
        if (shots->now == Shots::Failed) {
          if (shots->misfit || ++bad > 20) return fail("The desktop gives no pictures");
          std::this_thread::sleep_for(5ms);
          continue;
        }
        bad = 0;
        auto now = steady_clock::now();
        next = std::clamp(next + step, now + step / 2, now + step);
        if (turned) swap(back->pixels(), size_t(w) * h);
        publish(shots->shown);
      }
    });
  }
};
