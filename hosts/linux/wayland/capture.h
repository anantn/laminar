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
    shots = std::make_unique<Shots>();
    shots->open(ext_image_copy_capture_manager_v1_create_session(desk->capture, source, 0)); // without the pointer
    for (int i = 0; i < 100 && !shots->settled && !shots->over; ++i)
      if (!desk->turn(20)) return false;
    w = shots->w, h = shots->h;
    return shots->settled && w && h;
  }
  bool prepare() {
    // One of these has the bytes in our order. A monitor with 10 bits a colour offers neither yet.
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
      while (!stop.stop_requested()) {
        if (faster) std::this_thread::sleep_until(next);
        shots->ask(memory[back - &slots[0]], w, h);
        while (shots->now == Shots::Waiting && !shots->over) {
          if (stop.stop_requested()) return;
          if (!desk->turn(100)) return fail("The desktop is gone");
          if (shots->w != w || shots->h != h) return fail("The screen changed its size");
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
