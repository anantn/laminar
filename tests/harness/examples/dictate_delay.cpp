// What dictating does to the picture's delay, with the real model and encoder:
// a host sends moving pictures to a viewer over loopback, and someone dictates
// in some rounds and only keeps the microphone open in others. No screen is captured. Only a Mac's viewer decodes here.
// dictate_delay LIBDIR speech.pcm [WIDTH HEIGHT HZ ROUNDS]   (16 kHz mono
// float32), after `dictate --dictation on`. Prints milliseconds from a picture's
// capture to the viewer having decoded it, and pictures that never came.
#include "Live.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <thread>
#include <vector>
using namespace std::chrono;
static uint64_t now() {
#ifdef __APPLE__
  return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
#else
  return live_clock();
#endif
}
static bool inject(void *, Action) { return true; }

int main(int n, char **v) {
  if (int done = live_recognize(); done >= 0) return done;
  setvbuf(stdout, nullptr, _IONBF, 0);
  if (n < 3) return 2;
  const uint32_t w = n > 3 ? atoi(v[3]) : 2560, h = n > 4 ? atoi(v[4]) : 1440, hz = n > 5 ? atoi(v[5]) : 60;
  const int rounds = n > 6 ? atoi(v[6]) : 12;
  const char *address = "127.0.0.1:49958";
  std::atomic<bool> over{false};
  std::atomic<int> sent{0};
  std::atomic<uint64_t> held{0}; // The longest the host's thread was away.
  std::thread host([&] {
    // A window of text at the left that stays, and a textured scene that moves.
    const uint32_t margin = 512;
    std::vector<uint8_t> scene((w + margin) * h * 4), frame(w * h * 4);
    uint32_t seed = 1;
    for (uint32_t y = 0; y < h; ++y)
      for (uint32_t x = 0; x < w + margin; ++x) {
        auto p = &scene[(y * (w + margin) + x) * 4];
        seed = seed * 1664525 + 1013904223;
        int grain = seed >> 28, block = ((x / 37) * 7919 + (y / 29) * 104729) % 97;
        p[0] = x * 200 / (w + margin) + grain, p[1] = 60 + block + grain, p[2] = y * 200 / h + grain, p[3] = 255;
      }
    for (uint32_t y = 0; y < h; ++y)
      for (uint32_t x = 0; x < w; ++x) {
        uint32_t ink = (x % 11 < 6 && y % 22 < 13 && ((x / 11) * 31 + (y / 22) * 17 + (x % 11) * (y % 22)) % 5 < 2) ? 0xff202020 : 0xfff8f8f8;
        memcpy(&frame[(y * w + x) * 4], &ink, 4);
      }
    auto far = live_new(1);
    live_pairing(far, nullptr, 1);
    Adapter a{};
    a.inject = inject;
    live_adapter(far, a);
    if (live_recognizer(far, v[1]) != 1) { puts("Turn dictation on first: --dictation on"); exit(1); }
    Settings s{};
    if (live_open(far, address, "12345678", "", "", &s) <= 0) { puts("no viewer"); exit(1); }
    bool told = false;
    uint64_t due = now(), last = now();
    for (uint32_t i = 0; !over;) {
      if (live_step(far) < 0) break;
      if (!told) told = live_controlling(far, 1) == 1;
      Action b{};
      while (live_input(far, &b) == 1) {}
      auto t = now();
      held = std::max<uint64_t>(held, t - last), last = t;
      if (t >= due) {
        uint32_t left = w / 3, at = (i++ * 6) % margin;
        for (uint32_t y = 0; y < h; ++y)
          memcpy(&frame[(y * w + left) * 4], &scene[(y * (w + margin) + left + at) * 4], (w - left) * 4);
        if (live_frame(far, frame.data(), w * 4, now(), 0) < 0) { puts("frame refused"); break; }
        ++sent;
        due += 1000000000ull / hz;
        if (due + 100000000ull < now()) due = now();
        last = now();
      }
      std::this_thread::sleep_for(microseconds(200));
    }
    live_close(far);
    live_free(far);
  });
  std::this_thread::sleep_for(milliseconds(200));
  auto near = live_new(0);
  Settings s{};
  s.width = w, s.height = h, s.scale = 1;
  if (live_open(near, address, "12345678", "", "", &s) <= 0) return 1;
  std::vector<uint8_t> base(w * h * 4), video(w * h * 4);
  std::vector<double> waited, came; // decoded, and arrived
  uint64_t seen = 0;
  char heard[1024];
  int words = 0;
  auto run = [&](uint64_t until, int want = -1) {
    while (now() < until) {
      live_step(near);
      Sample q{};
      while (live_layers(near, base.data(), video.data(), &q) > 0)
        if (q.capture > seen) {
          seen = q.capture;
          waited.push_back((double(std::max(q.arrival, q.decoded)) - double(q.capture)) / 1e6);
          came.push_back((double(q.arrival) - double(q.capture)) / 1e6);
        }
      if (int st = live_heard(near, heard); st) {
        if (st == 3 && *heard) printf("stopped: %s\n", heard);
        words += st == 2 && *heard;
        if (st == want) return true;
      }
      std::this_thread::sleep_for(microseconds(200));
    }
    return false;
  };
  auto after = [](double seconds) { return now() + uint64_t(seconds * 1e9); };
  std::vector<float> pcm(16000 * 600);
  FILE *f = fopen(v[2], "rb");
  if (!f) return 3;
  pcm.resize(fread(pcm.data(), 4, pcm.size(), f));
  fclose(f);
  run(after(5)); // the rate settles
  size_t at = 0;
  bool was = false;
  for (int round = 0; round < rounds; ++round) {
    int kind = std::vector{0, 1, 2, 2, 1, 0}[round % 6]; // Drift hits all alike.
    bool on = kind;
    if (on != was) {
      live_dictate(near, was = on);
      if (on && !run(after(30), 2)) { puts("It never listened"); exit(1); }
      run(after(1));
    }
    waited.clear(), came.clear(), words = 0, held = 0;
    int before = sent;
    uint64_t due = now(), end = after(10);
    while (now() < end) {
      if (on) {
        float up[960];
        for (int j = 0; j < 960; ++j) up[j] = kind == 2 ? pcm[(at + j / 3) % pcm.size()] : j % 2 * 1e-4f;
        at += 320;
        live_say(near, up, 960);
      }
      run(due += 20000000);
    }
    int offered = sent - before;
    std::sort(waited.begin(), waited.end());
    std::sort(came.begin(), came.end());
    auto part = [&](double p) { return waited.empty() ? 0 : waited[std::min(waited.size() - 1, size_t(p * waited.size()))]; };
    printf("%-9s %4zu of %4d pictures  p50 %5.1f  p95 %5.1f  p99 %5.1f  longest %5.1f  arrived p50 %5.1f  host away %5.1f ms  captions %d\n",
           std::vector{"quiet", "silence", "speech"}[kind], waited.size(), offered, part(.5), part(.95), part(.99), part(1), came.empty() ? 0 : came[came.size() / 2], held / 1e6, words);
  }
  over = true;
  host.join();
  live_close(near);
  live_free(near);
}
