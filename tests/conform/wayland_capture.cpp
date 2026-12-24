// How fast a Wayland desktop hands over pictures of its first monitor, and how long the
// host's comparison of each takes. Run it in the desktop, beside something that moves:
//   wayland_capture [SECONDS] [MONITOR]
#include <algorithm>
#include <array>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <thread>
#include <vector>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <sys/shm.h>
#include "Live.h"
#include "hosts/linux/video.h"
#include "hosts/linux/wayland/capture.h"

extern "C" void live_note(const char *) {}
extern "C" uint64_t live_clock() {
  return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();
}
static double ms(uint64_t ns) { return ns / 1e6; }
static void report(const char *name, std::vector<double> t) {
  if (t.empty()) return void(printf("%-34s none\n", name));
  std::sort(t.begin(), t.end());
  printf("%-34s p50 %6.2f  p95 %6.2f  p99 %6.2f  most %6.2f ms\n", name, t[t.size() / 2], t[t.size() * 95 / 100], t[t.size() * 99 / 100], t.back());
}
int main(int argc, char **argv) {
  double seconds = argc > 1 ? atof(argv[1]) : 5;
  if (cuda) CU(cuInit)(0);
  Shown s;
  unsigned w, h;
  if (!s.open(argc > 2 ? argv[2] : "", w, h) || !s.prepare()) return 1;
  printf("%s %ux%u at %.1f Hz, formats", s.id.c_str(), w, h, s.hz / 1000.);
  for (auto f : s.shots->formats) printf(" %#x", f);
  printf("%s\n", s.turned ? ", red and blue swapped" : "");
  std::vector<double> gap, copy, whole, compared;
  Compare compare;
  auto back = 0, last = 1;
  uint64_t start = live_clock(), before = 0;
  unsigned n = 0, changed = 0;
  while (live_clock() - start < seconds * 1e9) {
    auto asked = live_clock();
    s.shots->ask(s.memory[back], w, h);
    while (s.shots->now == Shots::Waiting && live_clock() - start < seconds * 1e9)
      if (!s.desk->turn(50)) return fprintf(stderr, "The desktop is gone\n"), 1;
    if (s.shots->now != Shots::Ready) break;
    auto ready = live_clock();
    if (s.shots->shown) copy.push_back(ms(ready - s.shots->shown));
    whole.push_back(ms(ready - asked));
    bool any = compare(s.slots[back], s.slots[last], s.slots[last]);
    compared.push_back(ms(live_clock() - ready));
    if (any) {
      if (before) gap.push_back(ms(ready - before));
      before = ready, ++changed, std::swap(back, last);
    }
    ++n;
  }
  double t = (live_clock() - start) / 1e9;
  printf("%u pictures in %.1f s, %u of them new: %.1f a second\n", n, t, changed, changed / t);
  report("from one new picture to the next", gap);
  report("asked until it is here", whole);
  report("the desktop's own copying", copy);
  report("comparing", compared);
}
