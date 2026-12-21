// A drawn host with dictation, for viewers under test (clients/apple/duo_dictation_test.sh).
// dictate_host ADDRESS LIBDIR SECONDS: pairs with 12345678, draws a white page at
// the agreed size, and prints what dictation types instead of typing it:
//   TYPED <epoch ms> <key> <char>    a key, from dictation or the viewer
//   SESSION <epoch ms> open|ended
// Every session one after another, until SECONDS. Loopback only.
#include "Live.h"
#include <chrono>
#include <cstdio>
#include <cstring>
#include <time.h>
#include <thread>
#include <vector>
using namespace std::chrono;
static long long ms() { return duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count(); }
static bool inject(void *, Action) { return false; }

int main(int n, char **v) {
  if (int done = live_recognize(); done >= 0) return done;
  setvbuf(stdout, nullptr, _IONBF, 0);
  if (n < 4 || strncmp(v[1], "127.", 4) != 0) return 2;
  auto end = steady_clock::now() + seconds(atoi(v[3]));
  auto far = live_new(1);
  live_pairing(far, nullptr, 1);
  Adapter a{};
  a.inject = inject;
  live_adapter(far, a);
  if (live_recognizer(far, v[2]) != 1) { puts("Turn dictation on first: --dictation on"); return 1; }
  std::thread([end] { std::this_thread::sleep_until(end); puts("LIMIT"); exit(0); }).detach();
  while (true) {
    Settings s{};
    s.width = 1920, s.height = 1080, s.mirror = 0;
    if (live_open(far, v[1], "12345678", "", "", &s) <= 0) { std::this_thread::sleep_for(milliseconds(300)); continue; }
    printf("SESSION %lld open %ux%u\n", ms(), s.width, s.height);
    std::vector<uint8_t> page(size_t(s.width) * s.height * 4, 255);
    bool told = false;
    uint32_t id = 0;
    auto drawn = steady_clock::now() - seconds(1);
    while (live_step(far) >= 0) {
      if (!told) told = live_controlling(far, 1) == 1;
      Action b{};
      while (live_input(far, &b) == 1) {
        if (b.kind == 4 || b.kind == 9)
          printf("TYPED %lld %u %c\n", ms(), b.key, b.key >= 32 && b.key < 127 ? char(b.key) : '.');
      }
      if (steady_clock::now() - drawn > seconds(1)) {
        drawn = steady_clock::now();
        live_frame(far, page.data(), size_t(s.width) * 4, clock_gettime_nsec_np(CLOCK_UPTIME_RAW), ++id == 1 ? 1 : 0);
      }
      std::this_thread::sleep_for(microseconds(500));
    }
    live_close(far);
    printf("SESSION %lld ended\n", ms());
  }
}
