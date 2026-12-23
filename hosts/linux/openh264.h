// H.264 on the processor (../windows/software.h) through OpenH264 (BSD). It is loaded from the
// system's own package and never shipped: H.264 is patented, and each distribution, or Cisco,
// answers for the library it hands out.
#pragma once
#include "note.h"
#include <cstddef>
#include <cstring>
#include <dlfcn.h>
#include <sched.h>
#include <stdexcept>
#include <string>
#include "../windows/software.h"
#include "wels/codec_api.h"

struct OpenH264 final : Software {
  ISVCEncoder *encoder = nullptr;
  SEncParamExt settings{};
  bool psnr = false, first = true;

  static void *library() {
    // By the numbers whose structures are known here: 2.4 and 2.5 are 7, 2.6 and 2.7 are 8.
    static void *so = [] {
      void *found = nullptr;
      for (auto name : {"libopenh264.so.8", "libopenh264.so.7"})
        if (!found) found = dlopen(name, RTLD_NOW);
      return found;
    }();
    return so;
  }
  template <class F> static F *symbol(const char *name) { return reinterpret_cast<F *>(dlsym(library(), name)); }
  static void ok(int code, const char *what) {
    if (code) throw std::runtime_error(std::string("OpenH264 ") + what + " " + std::to_string(code));
  }

  OpenH264(unsigned width, unsigned height) : Software(width, height, false) {
    if (!library()) throw std::runtime_error("No graphics card here encodes video. To let the processor do it, install OpenH264 (libopenh264)");
    auto version = symbol<void(OpenH264Version *)>("WelsGetCodecVersionEx");
    auto create = symbol<int(ISVCEncoder **)>("WelsCreateSVCEncoder");
    if (!version || !create) throw std::runtime_error("This OpenH264 can't be used");
    OpenH264Version v{};
    version(&v);
    if (v.uMajor != 2 || v.uMinor < 4 || v.uMinor > 7) throw std::runtime_error("OpenH264 " + std::to_string(v.uMajor) + "." + std::to_string(v.uMinor) + " isn't known here");
    psnr = v.uMinor >= 6;
    ok(create(&encoder), "create");
    try { start(); } catch (...) { close(); throw; }
    auto name = "OpenH264 " + std::to_string(v.uMajor) + "." + std::to_string(v.uMinor) + "." + std::to_string(v.uRevision);
    note("The processor encodes: %s, H.264 %ux%u, %d threads\n", name.c_str(), w, h, int(settings.iMultipleThreadIdc));
    live_encoder((name + " on the processor").c_str());
  }
  void start() {
    int quiet = WELS_LOG_QUIET;
    encoder->SetOption(ENCODER_OPTION_TRACE_LEVEL, &quiet);
    ok(encoder->GetDefaultParams(&settings), "defaults");
    auto &s = settings;
    s.iUsageType = SCREEN_CONTENT_REAL_TIME;
    s.iPicWidth = w, s.iPicHeight = h;
    s.fMaxFrameRate = 60;
    s.iRCMode = RC_OFF_MODE; // the QP of each picture comes from here
    s.iTargetBitrate = 10000000, s.iMaxBitrate = UNSPECIFIED_BIT_RATE;
    s.iTemporalLayerNum = s.iSpatialLayerNum = 1;
    s.iComplexityMode = LOW_COMPLEXITY;
    s.uiIntraPeriod = 0;
    s.iNumRefFrame = 1;
    s.eSpsPpsIdStrategy = CONSTANT_ID;
    s.iEntropyCodingModeFlag = 1;
    s.bEnableFrameSkip = s.bEnableLongTermReference = s.bEnableDenoise = s.bEnableAdaptiveQuant = false;
    s.bEnableBackgroundDetection = s.bEnableSceneChangeDetect = false;
    // One slice for each thread. A core stays free for the programs and the session.
    cpu_set_t cores; // a container may have fewer than the computer
    CPU_ZERO(&cores);
    int have = sched_getaffinity(0, sizeof cores, &cores) ? 2 : CPU_COUNT(&cores);
    s.iMultipleThreadIdc = std::clamp(have - 1, 1, int(std::clamp(h / 128, 1u, 8u)));
    auto &l = s.sSpatialLayers[0];
    l.iVideoWidth = w, l.iVideoHeight = h;
    l.fFrameRate = 60;
    l.iSpatialBitrate = s.iTargetBitrate, l.iMaxSpatialBitrate = UNSPECIFIED_BIT_RATE;
    l.uiProfileIdc = PRO_HIGH;
    l.sSliceArgument.uiSliceMode = s.iMultipleThreadIdc > 1 ? SM_FIXEDSLCNUM_SLICE : SM_SINGLE_SLICE;
    l.sSliceArgument.uiSliceNum = s.iMultipleThreadIdc;
    // BT.709, limited range.
    l.bVideoSignalTypePresent = l.bColorDescriptionPresent = true;
    l.uiVideoFormat = 5, l.bFullRange = false;
    l.uiColorPrimaries = l.uiTransferCharacteristics = l.uiColorMatrix = 1;
    ok(encoder->InitializeExt(&s), "start");
    int annexB = videoFormatI420;
    ok(encoder->SetOption(ENCODER_OPTION_DATAFORMAT, &annexB), "format");
  }
  void close() {
    if (!encoder) return;
    encoder->Uninitialize();
    symbol<void(ISVCEncoder *)>("WelsDestroySVCEncoder")(encoder);
    encoder = nullptr;
  }
  ~OpenH264() { close(); }

  size_t picture(bool key, int qp, uint64_t pts, uint8_t *dst, size_t cap) override {
    settings.sSpatialLayers[0].iDLayerQp = qp;
    ok(encoder->SetOption(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, &settings), "settings");
    if (key && !first) ok(encoder->ForceIntraFrame(true), "key picture");
    SSourcePicture in{};
    in.iColorFormat = videoFormatI420;
    in.iPicWidth = w, in.iPicHeight = h;
    in.iStride[0] = w, in.iStride[1] = in.iStride[2] = w / 2;
    in.pData[0] = planes.data();
    in.pData[1] = in.pData[0] + size_t(w) * h, in.pData[2] = in.pData[1] + size_t(w) * h / 4;
    in.uiTimeStamp = pts / 1000000;
    SFrameBSInfo out{};
    ok(encoder->EncodeFrame(&in, &out), "picture");
    first = false;
    size_t n = 0;
    // Before 2.6 a layer ended before its PSNR values.
    struct Short { unsigned char ids[3]; EVideoFrameType type; unsigned char kind; int sub, count; int *lengths; unsigned char *bytes; };
    static_assert(offsetof(Short, bytes) == offsetof(SLayerBSInfo, pBsBuf));
    for (int i = 0; i < out.iLayerNum; ++i) {
      auto at = reinterpret_cast<const char *>(out.sLayerInfo) + i * (psnr ? sizeof(SLayerBSInfo) : sizeof(Short));
      auto layer = reinterpret_cast<const Short *>(at);
      size_t size = 0;
      for (int k = 0; k < layer->count; ++k) size += layer->lengths[k];
      if (n + size <= cap) memcpy(dst + n, layer->bytes, size);
      n += size;
    }
    if (!n || n > cap) throw std::runtime_error("OpenH264 picture of " + std::to_string(n) + " bytes");
    return n;
  }
};
