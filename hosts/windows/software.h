// H.264 on the processor, for a computer where no graphics card encodes: a virtual machine, an old
// server. What OpenH264 on Linux and Windows' own encoder share: the colours and the rate.
// Both only predict from the picture before, so a loss takes a key picture.
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <vector>

struct Software {
  unsigned w, h;
  bool pairs; // the colours as pairs (NV12), or each in a plane of its own (I420)
  std::vector<uint8_t> planes, small;
  double cost[2]{}, debt = 0; // bits at QP 0 of the last inter and key picture; bits sent ahead of the rate
  uint64_t last = 0;
  bool started = false;

  Software(unsigned width, unsigned height, bool nv12) : w(width), h(height), pairs(nv12), planes(size_t(w) * h * 3 / 2) {}
  virtual ~Software() = default;
  Software(const Software &) = delete;
  // Code the picture in `planes`. The unit is whole, or it throws.
  virtual size_t picture(bool key, int qp, uint64_t pts, uint8_t *dst, size_t cap) = 0;

  // BGRX to limited BT.709. A colour sits at the left pixel of each four, as decoders expect.
  __attribute__((always_inline)) static inline void two(const uint8_t *a, const uint8_t *b, uint8_t *__restrict y, uint8_t *__restrict z,
                                                        uint8_t *__restrict u, uint8_t *__restrict v, unsigned w, bool pairs) {
    auto luma = [w](const uint8_t *in, uint8_t *__restrict out) {
      for (unsigned x = 0; x < w; ++x)
        out[x] = (in[4 * x + 2] * 11966 + in[4 * x + 1] * 40254 + in[4 * x] * 4064 + (16 << 16) + 32768) >> 16;
    };
    luma(a, y), luma(b, z);
    // Eight parts in each sum, so 19 bits of fraction.
    auto sum = [&](unsigned x, int c, unsigned before) {
      const uint8_t *p = a + 8 * x + c, *q = b + 8 * x + c;
      return p[-int(before)] + 2 * p[0] + p[4] + q[-int(before)] + 2 * q[0] + q[4];
    };
    auto cb = [](int b, int g, int r) { return uint8_t((r * -6596 + g * -22189 + b * 28785 + (128 << 19) + (1 << 18)) >> 19); };
    auto cr = [](int b, int g, int r) { return uint8_t((r * 28785 + g * -26145 + b * -2640 + (128 << 19) + (1 << 18)) >> 19); };
    auto put = [&](unsigned x, unsigned before) {
      int blue = sum(x, 0, before), green = sum(x, 1, before), red = sum(x, 2, before);
      if (pairs) u[2 * x] = cb(blue, green, red), u[2 * x + 1] = cr(blue, green, red);
      else u[x] = cb(blue, green, red), v[x] = cr(blue, green, red);
    };
    put(0, 0);
    for (unsigned x = 1; x < w / 2; ++x) put(x, 4);
  }
#if defined(__x86_64__) || defined(__i386__)
  __attribute__((target("avx2"))) static void fast(const uint8_t *a, const uint8_t *b, uint8_t *y, uint8_t *z, uint8_t *u, uint8_t *v, unsigned w, bool pairs) {
    pairs ? two(a, b, y, z, u, v, w, true) : two(a, b, y, z, u, v, w, false);
  }
#endif
  static void slow(const uint8_t *a, const uint8_t *b, uint8_t *y, uint8_t *z, uint8_t *u, uint8_t *v, unsigned w, bool pairs) {
    two(a, b, y, z, u, v, w, pairs);
  }
  // `wide` is the screen's width. One that is too large for H.264 is coded at half its size.
  void convert(const uint8_t *pixels, size_t stride, unsigned wide) {
    if (wide >= 2 * w) {
      small.resize(size_t(w) * h * 4);
      for (unsigned r = 0; r < h; ++r) {
        const uint8_t *a = pixels + 2 * r * stride, *b = a + stride;
        uint8_t *__restrict to = &small[size_t(r) * w * 4];
        for (unsigned x = 0; x < w; ++x)
          for (int c = 0; c < 4; ++c) to[4 * x + c] = (a[8 * x + c] + a[8 * x + c + 4] + b[8 * x + c] + b[8 * x + c + 4] + 2) >> 2;
      }
      pixels = small.data(), stride = size_t(w) * 4;
    }
#if defined(__x86_64__) || defined(__i386__)
    static const auto rows = __builtin_cpu_supports("avx2") ? fast : slow;
#else
    static const auto rows = slow;
#endif
    auto y = planes.data(), u = y + size_t(w) * h, v = u + size_t(w) * h / 4;
    const unsigned across = pairs ? w : w / 2;
    for (unsigned i = 0; i < h; i += 2, pixels += 2 * stride)
      rows(pixels, pixels + stride, y + size_t(i) * w, y + size_t(i + 1) * w, u + size_t(i / 2) * across, v + size_t(i / 2) * across, w, pairs);
  }

  // As in hevc.h, the QP of each picture follows from what the last ones cost.
  size_t encode(const uint8_t *pixels, size_t stride, unsigned wide, const VideoSettings &s, uint8_t *dst, size_t cap, uint8_t *used) {
    convert(pixels, stride, wide);
    bool key = !started || s.reset;
    const double share = double(s.bps) / s.hz;
    debt = std::max(0., debt - (s.pts - last) * 1e-9 * s.bps);
    last = s.pts;
    double room = std::max(s.vbv_bits - debt, share);
    if (s.frame_limit) room = std::min(room, s.frame_limit * 8.);
    if (!cost[key]) cost[key] = key ? w * h * 24. : cost[1] / 8;
    double target = key ? room * .8 : std::max(share + (share - debt) / 4, share / 4);
    auto fit = [&](double bits, double most) {
      return int(std::clamp(6 * std::log2(cost[key] / bits), double(s.min_qp), most) + .5);
    };
    int qp = fit(target, s.max_qp);
    size_t n = picture(key, qp, s.pts, dst, cap);
    cost[key] = std::max(n * 8 * std::exp2(qp / 6.), cost[key] / 2);
    auto refused = [&] { return s.frame_limit && n + 64 > s.frame_limit; };
    // A cut that is too large for the link: once more and coarser, as a key picture, because the
    // encoder already predicts from the one that won't be sent.
    if (refused() && qp < 51) {
      if (!key) cost[1] = std::max(cost[1], cost[0]);
      key = true;
      qp = std::max(fit(room * .8, 51), qp + 1);
      n = picture(true, qp, s.pts, dst, cap);
      cost[1] = n * 8 * std::exp2(qp / 6.);
    }
    *used = qp;
    started = !refused();
    if (!started) return SIZE_MAX;
    debt += n * 8;
    return n;
  }
};
