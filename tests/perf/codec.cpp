// The Linux host's encoder on the processor, and the same library's decoder.
#include "Live.h"
#include "../../hosts/linux/openh264.h"
#include <cstdio>
#include <vector>
extern "C" void live_encoder(const char *) {}

extern "C" void *perf_encoder(unsigned w, unsigned h) try {
  return static_cast<Software *>(new OpenH264(w, h));
} catch (const std::exception &e) {
  return fprintf(stderr, "%s\n", e.what()), nullptr;
}
extern "C" void perf_encoder_free(void *p) { delete static_cast<Software *>(p); }
extern "C" size_t perf_encode(void *p, const uint8_t *pixels, size_t stride, unsigned w, const VideoSettings *s, uint8_t *out, size_t cap,
                              uint8_t *qp) try {
  return static_cast<Software *>(p)->encode(pixels, stride, w, *s, out, cap, qp);
} catch (const std::exception &e) {
  return fprintf(stderr, "%s\n", e.what()), 0;
}

extern "C" void *perf_decoder() {
  ISVCDecoder *d = nullptr;
  auto create = OpenH264::library() ? OpenH264::symbol<long(ISVCDecoder **)>("WelsCreateDecoder") : nullptr;
  if (!create || create(&d)) return nullptr;
  int quiet = WELS_LOG_QUIET;
  d->SetOption(DECODER_OPTION_TRACE_LEVEL, &quiet);
  SDecodingParam p{};
  p.sVideoProperty.eVideoBsType = VIDEO_BITSTREAM_AVC;
  p.eEcActiveIdc = ERROR_CON_DISABLE; // A viewer shows no picture that has a hole.
  return d->Initialize(&p) ? nullptr : d;
}
extern "C" void perf_decoder_free(void *p) {
  if (!p) return;
  static_cast<ISVCDecoder *>(p)->Uninitialize();
  OpenH264::symbol<void(ISVCDecoder *)>("WelsDestroyDecoder")(static_cast<ISVCDecoder *>(p));
}
// A unit with start codes to BGRX, in limited BT.709 with the colours at the left of each pair.
extern "C" bool perf_decode(void *p, const uint8_t *data, int n, int w, int h, uint8_t *out) {
  auto d = static_cast<ISVCDecoder *>(p);
  uint8_t *planes[3]{};
  SBufferInfo info{};
  int state = d->DecodeFrameNoDelay(data, n, planes, &info);
  auto &b = info.UsrData.sSystemBuffer;
  if (state || info.iBufferStatus != 1 || b.iWidth != w || b.iHeight != h) {
    fprintf(stderr, "Not decoded: %d bytes, state %d, %d pictures, %dx%d for %dx%d\n", n, state, info.iBufferStatus, b.iWidth, b.iHeight, w, h);
    return false;
  }
  auto clip = [](int v) { return uint8_t(std::clamp(v >> 16, 0, 255)); };
  std::vector<int> cb(w + 1), cr(w + 1);
  for (int y = 0; y < h; ++y, out += 4 * w) {
    auto l = planes[0] + y * b.iStride[0], u = planes[1] + y / 2 * b.iStride[1], v = planes[2] + y / 2 * b.iStride[1];
    if (y % 2 == 0)
      for (int c = 0; c < w / 2; ++c) {
        int e = std::min(c + 1, w / 2 - 1);
        cb[2 * c] = 2 * u[c] - 256, cb[2 * c + 1] = u[c] + u[e] - 256;
        cr[2 * c] = 2 * v[c] - 256, cr[2 * c + 1] = v[c] + v[e] - 256;
      }
    for (int x = 0; x < w; ++x) {
      int luma = (l[x] - 16) * 76309 + 32768;
      out[4 * x] = clip(luma + cb[x] * 69219);
      out[4 * x + 1] = clip(luma - cb[x] * 6988 - cr[x] * 17462);
      out[4 * x + 2] = clip(luma + cr[x] * 58745);
      out[4 * x + 3] = 255;
    }
  }
  return true;
}
