// Dictation end to end on one machine, with the real model: a viewer speaks
// files to a host over loopback, and the host's typing is printed, not typed.
// dictate LIBDIR file.pcm...   (16 kHz mono float32), after `dictate --dictation on`
// Prints the text, how long after its last word each phrase was typed, how long
// Return waited, and the memory and processor time of the recognizing process.
#include "Live.h"
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>
using namespace std::chrono;
static double now() { return duration<double>(steady_clock::now().time_since_epoch()).count(); }
static bool inject(void *, Action) { return false; }

int main(int n, char **v) {
  if (int done = live_recognize(); done >= 0) return done;
  setvbuf(stdout, nullptr, _IONBF, 0);
  if (n < 3) return 2;
  const char *address = "127.0.0.1:49957";
  std::atomic<bool> over{false};
  std::atomic<double> typed{0}, returned{0};
  std::string text;
  std::thread host([&] {
    auto far = live_new(1);
    live_pairing(far, nullptr, 1);
    Adapter a{};
    a.inject = inject;
    live_adapter(far, a);
    if (live_recognizer(far, v[1]) != 1) { puts("Turn dictation on first: --dictation on"); exit(1); }
    Settings s{};
    if (live_open(far, address, "12345678", "", "", &s) <= 0) exit(1);
    bool told = false;
    while (!over) {
      if (live_step(far) < 0) break;
      if (!told) told = live_controlling(far, 1) == 1;
      Action b{};
      while (live_input(far, &b) == 1) {
        if (b.key == 13) returned = now(), text += '\n';
        else if (b.key < 128) typed = now(), text += char(b.key);
        else text += '?';
      }
      std::this_thread::sleep_for(microseconds(500));
    }
    live_close(far);
    live_free(far);
  });
  std::this_thread::sleep_for(milliseconds(200));
  auto near = live_new(0);
  Settings s{};
  s.width = 1280, s.height = 720, s.scale = 1;
  if (live_open(near, address, "12345678", "", "", &s) <= 0) return 1;
  char heard[1024];
  auto run = [&](double until, int want = -1) {
    int state = 0;
    while (now() < until) {
      live_step(near);
      if (int h = live_heard(near, heard); h) {
        state = h;
        if (h == 3 && *heard) printf("stopped: %s\n", heard);
        if (h == want) break;
      }
      std::this_thread::sleep_for(microseconds(500));
    }
    return state;
  };
  run(now() + 1);
  if (live_dictation(near, -1) != 1) { puts("The host doesn't offer dictation"); exit(1); }
  double began = now();
  live_dictate(near, 1);
  while (run(now() + 30, 2) != 2) { puts("It never listened"); exit(1); }
  printf("listening after %.0f ms\n", (now() - began) * 1000);
  for (int i = 2; i < n; ++i) {
    FILE *f = fopen(v[i], "rb");
    if (!f) return 3;
    std::vector<float> pcm(16000 * 600);
    pcm.resize(fread(pcm.data(), 4, pcm.size(), f));
    fclose(f);
    double due = now(), last = 0;
    auto play = [&](const float *p, size_t k) {
      float up[960];
      for (size_t at = 0; at + 320 <= k; at += 320) {
        for (int j = 0; j < 960; ++j) up[j] = p ? p[at + j / 3] : 0;
        if (p) for (int j = 0; j < 320; ++j) if (std::fabs(p[at + j]) > .02f) last = now();
        live_say(near, up, 960);
        run(due += .02);
      }
    };
    play(pcm.data(), pcm.size());
    double spoke = last;
    play(nullptr, 40000);
    printf("%s: typed %.2f s after the last word\n", v[i], typed - spoke);
    play(pcm.data(), pcm.size());
    double pressed = now();
    Action r{};
    r.kind = 4, r.key = 13;
    live_input(near, &r);
    play(nullptr, 40000);
    printf("  Return straight after it waited %.0f ms\n", (returned - pressed) * 1000);
  }
  live_dictate(near, 0);
  run(now() + 2);
  over = true;
  host.join();
  live_close(near);
  live_free(near);
  puts(text.c_str());
}
