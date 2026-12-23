// The hosts' encoders on the processor (hosts/windows/software.h) by themselves. BGRX pictures come in,
// and the H.264 that a host would send goes to a file. Prints what each picture took.
//
//   ffmpeg -i GAME -vf scale=1920:1080 -pix_fmt bgra -f rawvideo - | bench 1920 1080 MBITS OUT.h264
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <chrono>
#include "Live.h"
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include "../../hosts/windows/mf_encoder.h"
using Encoder = WindowsH264;
#else
#include "../../hosts/linux/openh264.h"
using Encoder = OpenH264;
#endif
extern "C" void live_encoder(const char *) {}
extern "C" void live_note(const char *s) { fputs(s, stderr); }
static double ms() { return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now().time_since_epoch()).count(); }
int main(int argc, char **argv) try {
  if (argc < 5) return 2;
  unsigned w = atoi(argv[1]), h = atoi(argv[2]);
  double rate = atof(argv[3]) * 1e6;
  auto out = fopen(argv[4], "wb");
  std::vector<uint8_t> in(size_t(w) * h * 4), unit(1 << 24);
  std::vector<double> took, colours;
#ifdef _WIN32
  _setmode(0, _O_BINARY);
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
#endif
  Encoder e(w, h);
  size_t total = 0, most = 0;
  int qps = 0;
  for (unsigned i = 0; fread(in.data(), 1, in.size(), stdin) == in.size(); ++i) {
    VideoSettings s{};
    s.hz = 60, s.bps = rate, s.pts = uint64_t(i + 1) * 1000000000 / 60;
    s.min_qp = 12, s.max_qp = 51, s.vbv_bits = rate / 20, s.frame_limit = argc > 5 ? atoi(argv[5]) : 0;
    s.generation = i + 1;
    s.reset = argc > 6 && i % atoi(argv[6]) == 0;
    uint8_t qp = 0;
    double a = ms();
    e.convert(in.data(), w * 4, w);
    double b = ms();
    size_t n = e.encode(in.data(), w * 4, w, s, unit.data(), unit.size(), &qp);
    took.push_back(ms() - b), colours.push_back(b - a);
    if (n == SIZE_MAX) { // too large for the link, and not sent
      printf("picture %u refused at QP %d\n", i, qp);
      continue;
    }
    fwrite(unit.data(), 1, n, out);
    total += n, qps += qp;
    if (i) most = std::max(most, n);
  }
  fclose(out);
  int n = took.size();
  if (!n) throw std::runtime_error("no pictures came");
  std::sort(took.begin(), took.end()), std::sort(colours.begin(), colours.end());
  printf("%d pictures; ms typical %.1f, slowest 5%% %.1f, of it colours %.1f; %.1f Mb/s at 60 a second, mean QP %.1f, largest %zu KB\n", n, took[n / 2],
         took[n * 95 / 100], colours[n / 2], total * 8. * 60 / n / 1e6, double(qps) / n, most >> 10);
} catch (const std::exception &e) {
  return fprintf(stderr, "%s\n", e.what()), 1;
}
