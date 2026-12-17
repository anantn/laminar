// HEVC for GPUs that leave the headers, the references and the rate to us: VA-API on Linux,
// D3D12 on Windows. Each picture names the one it predicts from, so a loss or a refused
// picture continues from an earlier picture instead of a keyframe.
#pragma once
#include <algorithm>
#include <bit>
#include <cmath>
#include <stdexcept>
#include <string>
#include <vector>

struct Bits {
  std::vector<uint8_t> out;
  unsigned count = 0, zeros = 0;
  uint8_t byte = 0;
  void raw(uint8_t v) { out.push_back(v), zeros = v ? 0 : zeros + 1; }
  Bits &u(unsigned n, uint32_t v) {
    while (n--) {
      byte = byte << 1 | (v >> n & 1);
      if (++count % 8) continue;
      if (zeros >= 2 && byte < 4) raw(3), count += 8;
      raw(byte);
    }
    return *this;
  }
  Bits &ue(uint32_t v) {
    unsigned n = std::bit_width(v + 1);
    return u(n - 1, 0).u(n, v + 1);
  }
  Bits &se(int v) { return ue(v > 0 ? 2 * v - 1 : -2 * v); }
  Bits &nal(unsigned type) {
    out.insert(out.end(), {0, 0, 0, 1});
    count += 32, zeros = 0;
    return u(16, type << 9 | 1);
  }
  Bits &end() { // rbsp_trailing_bits, byte_alignment
    u(1, 1);
    return u((8 - count % 8) % 8, 0);
  }
};

// One side of the picture, rounded up to whole blocks. A size the chip does not
// take stops here: the driver may pass it on and hang the GPU.
struct Range {
  unsigned size, min = 1, max = 8192, block = 16;
  unsigned coded() const {
    unsigned n = (size + block - 1) / block * block;
    if (size < min || n > max)
      throw std::runtime_error("This GPU encodes " + std::to_string(min) + " to " + std::to_string(max) + " pixels a side, not " + std::to_string(size));
    return n;
  }
};

struct Hevc {
  static constexpr unsigned KEPT = 3; // confirmed, waiting for confirmation, previous
  struct Picture {
    unsigned slot; // of KEPT + 1
    unsigned generation;
    int poc;
  };
  // As the headers write them: powers of two above 8 for blocks, above 4 for transforms.
  struct Blocks {
    unsigned min, max, small, large, inter, intra;
    bool amp, sao;
  } blocks{};
  unsigned w, h, cw = 0, ch = 0;
  int poc = 0;
  // Constant QP, chosen per picture: exact limits, a known QP and the same behaviour on every driver.
  double cost[2]{}, debt = 0; // bits at QP 0 of the last inter and key picture; bits sent ahead of the rate
  uint64_t last = 0;
  std::vector<Picture> kept; // oldest first
  Hevc(unsigned width, unsigned height) : w(width), h(height) {}
  // Code the uploaded picture. The unit is whole, or it throws.
  virtual size_t picture(const Picture &now, bool key, int qp, uint8_t *dst, size_t cap) = 0;

  unsigned idc() const { return w * h > 8912896 ? 186 : 156; }
  Bits level(Bits b) {
    // Main profile, main tier, no reordering, KEPT references.
    return b.u(8, 1).u(32, 0x60000000).u(4, 9).u(32, 0).u(12, 0).u(8, idc());
  }
  Bits sequence() { // VPS and SPS
    Bits b;
    b = level(b.nal(32).u(4, 0).u(2, 3).u(6, 0).u(3, 0).u(1, 1).u(16, 0xffff));
    b.u(1, 1).ue(KEPT).ue(0).ue(0).u(6, 0).ue(0).u(2, 0).end();

    b = level(b.nal(33).u(4, 0).u(3, 0).u(1, 1));
    b.ue(0).ue(1).ue(cw).ue(ch).u(1, 1).ue(0).ue((cw - w) / 2).ue(0).ue((ch - h) / 2);
    b.ue(0).ue(0).ue(12).u(1, 1).ue(KEPT).ue(0).ue(0);
    auto &k = blocks;
    b.ue(k.min).ue(k.max - k.min).ue(k.small).ue(k.large - k.small).ue(k.inter).ue(k.intra);
    b.u(1, 0).u(1, k.amp).u(1, k.sao).u(1, 0).ue(0).u(3, 0);
    // VUI: BT.709, limited range.
    return b.u(1, 1).u(2, 0).u(1, 1).u(3, 5).u(1, 0).u(1, 1).u(24, 0x010101).u(8, 0).end();
  }

  size_t encode(const VideoSettings &s, uint8_t *dst, size_t cap, uint8_t *used) {
    if (s.reset) std::erase_if(kept, [&](auto &p) { return p.generation > s.acked; });
    bool key = kept.empty();
    if (key) poc = 0;
    Picture now{0, s.generation, poc};
    for (unsigned i = 0; i <= KEPT; ++i)
      if (std::none_of(kept.begin(), kept.end(), [&](auto &p) { return p.slot == i; })) now.slot = i;

    const double share = double(s.bps) / s.hz;
    debt = std::max(0., debt - (s.pts - last) * 1e-9 * s.bps);
    last = s.pts;
    double room = std::max(s.vbv_bits - debt, share);
    if (s.frame_limit) room = std::min(room, s.frame_limit * 8.);
    if (!cost[key]) cost[key] = key ? w * h * 24. : cost[1] / 8;
    // A keyframe may fill the buffer. The rest settle one picture ahead of the rate.
    double target = key ? room * .8 : std::max(share + (share - debt) / 4, share / 4);
    auto fit = [&](double bits, double most) {
      return int(std::clamp(6 * std::log2(cost[key] / bits), double(s.min_qp), most) + .5);
    };
    int qp = fit(target, s.max_qp);
    size_t n = picture(now, key, qp, dst, cap);
    cost[key] = std::max(n * 8 * std::exp2(qp / 6.), cost[key] / 2);
    // A cut costs far more than the picture before it. Now its cost is known, so code it once
    // more. Coarser than asked is better than refused.
    auto refused = [&] { return s.frame_limit && n + 64 > s.frame_limit; };
    if (int again = fit(room * .8, refused() ? 51 : s.max_qp); n * 8 > room && again > qp) {
      n = picture(now, key, qp = again, dst, cap);
      cost[key] = n * 8 * std::exp2(qp / 6.);
    }
    *used = qp;
    // Never sent, so never referenced: the next picture predicts from the same one as this did.
    if (refused()) return SIZE_MAX;
    debt += n * 8;
    ++poc;
    kept.push_back(now);
    unsigned sure = 0, next = now.generation;
    for (auto &k : kept) (k.generation <= s.acked ? sure : next) = k.generation <= s.acked ? k.generation : std::min(next, k.generation);
    std::erase_if(kept, [&](auto &k) { return k.generation != sure && k.generation != next && k.generation != now.generation; });
    return n;
  }
};
