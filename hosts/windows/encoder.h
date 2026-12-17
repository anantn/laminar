// One synchronous NVENC session per negotiated stream geometry and codec.
#include "note.h"
#include <algorithm>
#include <cstring>
#include <nvEncodeAPI.h>
#include <string>
#include "adapter.h"
// The NVIDIA card the encoder runs on, for the session logs. Windows reads
// it from the device; the Linux host fills it from CUDA.
static std::string nvenc_card;
struct Encoder {
  NV_ENCODE_API_FUNCTION_LIST api{};
  NV_ENC_CONFIG config{};
  NV_ENC_INITIALIZE_PARAMS init{};
  void *session = nullptr, *registered = nullptr, *output = nullptr;
  bool av1 = false, ltr = false, invalidate = false, unsent = false, fast = false;
  // Never overwrite the last confirmed LTR with an in-flight mark.
  unsigned slots = 0, marks[2]{}, frames = 0;
  // AV1: once a marked picture is invalidated, the driver accepts one more
  // mark in its slot and then refuses every picture (NVENC 8). Leave such a
  // slot alone until a keyframe clears it.
  bool spent[2]{};
  void forget(unsigned i) {
    spent[i] |= av1 && marks[i];
    marks[i] = 0;
  }
  std::vector<std::pair<unsigned,uint64_t>> pending;
  int confirmed(unsigned acked) const {
    int best = -1;
    for (unsigned i = 0; i < slots; ++i)
      if (marks[i] && marks[i] <= acked && (best < 0 || marks[i] > marks[best]))
        best = int(i);
    return best;
  }
  void check(NVENCSTATUS s, const char *op) {
    if (s != NV_ENC_SUCCESS) {
      fprintf(stderr, "%s: NVENC %d %s\n", op, s,
              session ? api.nvEncGetLastErrorString(session) : "");
      throw std::runtime_error(op);
    }
  }
#define NV(name, ...) check(api.nvEnc##name(session, __VA_ARGS__), #name)
  Encoder() {
#ifdef _WIN32
    static auto dll = LoadLibraryExW(L"nvEncodeAPI64.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll)
      throw std::runtime_error("Missing nvEncodeAPI64.dll");
    auto create = reinterpret_cast<decltype(&NvEncodeAPICreateInstance)>(
        GetProcAddress(dll, "NvEncodeAPICreateInstance"));
#else
    static auto dll = dlopen("libnvidia-encode.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!dll)
      throw std::runtime_error(dlerror());
    auto create = reinterpret_cast<decltype(&NvEncodeAPICreateInstance)>(
        dlsym(dll, "NvEncodeAPICreateInstance"));
#endif
    if (!create)
      throw std::runtime_error("Missing NVENC entry");
    api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
    check(create(&api), "CreateInstance");
  }
  ~Encoder() {
    if (output)
      api.nvEncDestroyBitstreamBuffer(session, output);
    if (registered)
      api.nvEncUnregisterResource(session, registered);
    if (session)
      api.nvEncDestroyEncoder(session);
  }
  int cap(NV_ENC_CAPS key) {
    NV_ENC_CAPS_PARAM p = {};
    p.version = NV_ENC_CAPS_PARAM_VER;
    p.capsToQuery = key;
    int value = 0;
    NV(GetEncodeCaps, init.encodeGUID, &p, &value);
    return value;
  }
  unsigned frameLimit = 0, ceiling = 48, floor = 0;
  void rate(unsigned bps, unsigned low = 0, unsigned vbv = 0) {
    auto &rc = config.rcParams;
    rc.rateControlMode = NV_ENC_PARAMS_RC_VBR;
    // The bitrate is the link's ceiling (parity is already reserved below it);
    // the QP floor is the quality target, so easy motion never fills it.
    rc.averageBitRate = rc.maxBitRate = bps;
    // The shared controller sizes the VBV in frames at the coded rate.
    rc.vbvBufferSize = vbv;
    rc.enableMinQP = rc.enableMaxQP = frameLimit != 0;
    // The engine asks for up to 64 in AV1, whose index ends at 255.
    unsigned high = !av1 ? ceiling : ceiling < 64 ? ceiling*4 : 255;
    rc.minQP = {low, low, low};
    rc.maxQP = {high, high, high};
    rc.vbvInitialDelay = rc.vbvBufferSize * 4 / 5;
    rc.targetQuality = av1 ? low / 4 : low;
    rc.enableLookahead = 0;
    rc.zeroReorderDelay = 1;
  }
  template <class T> void refresh(T &c) {
    c.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    c.chromaFormatIDC = 1;
    c.enableIntraRefresh = 0;
    c.intraRefreshPeriod = c.intraRefreshCnt = 0;
    slots = std::clamp(cap(NV_ENC_CAPS_NUM_MAX_LTR_FRAMES), 0, 2);
    ltr = slots > 0;
    c.enableLTR = ltr;
    c.ltrNumFrames = slots;
    if (ltr)
      c.maxNumRefFramesInDPB = slots + 2;
    note("NVENC %s %ux%u bps=%u intra=%d LTR=%d encoders=%d split=%u\n", av1 ? "AV1" : "HEVC",
            init.encodeWidth, init.encodeHeight, config.rcParams.averageBitRate,
            c.enableIntraRefresh, ltr, cap(NV_ENC_CAPS_NUM_ENCODER_ENGINES), init.splitEncodeMode);
    live_encoder((std::string("NVENC ") + nvenc_card).c_str());
  }
  NVENCSTATUS begin(void *device) {
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS p = {};
    p.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
    p.apiVersion = NVENCAPI_VERSION;
    p.device = device;
#ifdef _WIN32
    p.deviceType = NV_ENC_DEVICE_TYPE_DIRECTX;
    nvenc_card = device_adapter_name(static_cast<IUnknown *>(device));
#else
    p.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
#endif
    return api.nvEncOpenEncodeSessionEx(&p, &session);
  }
  // What the card's own driver says about HEVC. A GeForce GT 1030 has no encoder and refuses, but a
  // capable card has done the same for a while, so a host asks again (`again.h`). A GTX 750 lists
  // only H.264, and that is final. Any other trouble is no answer: a driver too old or not ready.
  enum Answer { Unsure, Can, Refuses, Without };
  // `why`: what it said, for the log. `av1`: only if it lists that, as cards do from the 40 series on.
  static Answer ask(void *device, std::string &why, bool *av1 = nullptr) noexcept try {
    Encoder e;
    if (auto s = e.begin(device)) {
      why = "NVENC doesn't open, error " + std::to_string(s);
      return s == NV_ENC_ERR_NO_ENCODE_DEVICE || s == NV_ENC_ERR_UNSUPPORTED_DEVICE ? Refuses : Unsure;
    }
    // Ask how many there are first. Without that, NVIDIA's Windows driver 621.47 says it filled all
    // the room it was given and leaves the list empty: from 23 Dec 2026 a 5090 passed for a card
    // without HEVC, and its host ran on D3D12, at 20 ms a picture instead of 4.
    uint32_t n = 0, got = 0;
    int s = e.api.nvEncGetEncodeGUIDCount(e.session, &n);
    std::vector<GUID> all(std::min(n, 64u));
    if (!s && n) s = e.api.nvEncGetEncodeGUIDs(e.session, all.data(), uint32_t(all.size()), &got);
    all.resize(std::min<size_t>(all.size(), got));
    auto has = [&](const GUID &g) { return std::any_of(all.begin(), all.end(), [&](auto &x) { return !memcmp(&x, &g, sizeof g); }); };
    if (av1) *av1 = has(NV_ENC_CODEC_AV1_GUID);
    if (has(NV_ENC_CODEC_HEVC_GUID)) return Can;
    why = "NVENC lists " + std::to_string(all.size()) + " codecs without HEVC, error " + std::to_string(s);
    // Every card with an encoder has H.264. A list without it is no list.
    return has(NV_ENC_CODEC_H264_GUID) ? Without : Unsure;
  } catch (const std::exception &x) {
    why = x.what();
    return Unsure;
  }
  void open(void *device, void *texture, unsigned w, unsigned h, bool codec,
            unsigned bps, unsigned hz) {
    av1 = codec;
    check(begin(device), "OpenEncodeSessionEx");
    init.version = NV_ENC_INITIALIZE_PARAMS_VER;
    init.encodeGUID = av1 ? NV_ENC_CODEC_AV1_GUID : NV_ENC_CODEC_HEVC_GUID;
    init.presetGUID = NV_ENC_PRESET_P4_GUID;
    init.tuningInfo = NV_ENC_TUNING_INFO_LOW_LATENCY;
    init.encodeWidth = init.darWidth = w;
    init.encodeHeight = init.darHeight = h;
    init.frameRateNum = hz;
    init.frameRateDen = 1;
    init.enablePTD = 1;
    // Each picture goes to up to three of the card's encoders in strips. On a 5090 at 3440x1440
    // that takes 5.0 ms to 2.0 (4K: 7.7 to 4.3) for 8% more data at the same quality; a card
    // with one encoder codes it whole. LAMINAR_SPLIT=0 codes it whole everywhere.
    const char *split = getenv("LAMINAR_SPLIT");
    init.splitEncodeMode = split && *split == '0' ? NV_ENC_SPLIT_DISABLE_MODE : NV_ENC_SPLIT_THREE_FORCED_MODE;
    NV_ENC_PRESET_CONFIG preset = {};
    preset.version = NV_ENC_PRESET_CONFIG_VER;
    preset.presetCfg.version = NV_ENC_CONFIG_VER;
    NV(GetEncodePresetConfigEx, init.encodeGUID, init.presetGUID, init.tuningInfo, &preset);
    config = preset.presetCfg;
    init.encodeConfig = &config;
    config.gopLength = NVENC_INFINITE_GOPLENGTH;
    config.frameIntervalP = 1;
    invalidate = cap(NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION) != 0;
    rate(bps);
    if (av1) {
      auto &c = config.encodeCodecConfig.av1Config;
      refresh(c);
      c.repeatSeqHdr = 1;
      c.colorPrimaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
      c.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
      c.matrixCoefficients = NV_ENC_VUI_MATRIX_COEFFS_BT709;
    } else {
      auto &c = config.encodeCodecConfig.hevcConfig;
      refresh(c);
      c.repeatSPSPPS = 1;
      // The presets differ here, and a change between them sends no new header.
      c.numRefL0 = NV_ENC_NUM_REF_FRAMES_2;
      c.ltrTrustMode = 0;
      auto &v = c.hevcVUIParameters;
      v.videoSignalTypePresentFlag = v.colourDescriptionPresentFlag = 1;
      v.colourPrimaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
      v.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
      v.colourMatrix = NV_ENC_VUI_MATRIX_COEFFS_BT709;
    }
    NV(InitializeEncoder, &init);
    NV_ENC_REGISTER_RESOURCE r = {};
    r.version = NV_ENC_REGISTER_RESOURCE_VER;
#ifdef _WIN32
    r.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
#else
    r.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
    r.pitch = w * 4;
#endif
    r.resourceToRegister = texture;
    r.width = w;
    r.height = h;
    r.bufferFormat = NV_ENC_BUFFER_FORMAT_ARGB;
    NV(RegisterResource, &r);
    registered = r.registeredResource;
    NV_ENC_CREATE_BITSTREAM_BUFFER buf = {};
    buf.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
    NV(CreateBitstreamBuffer, &buf);
    output = buf.bitstreamBuffer;
  }
  template <class T>
  void references(T &p, unsigned generation, unsigned acked, bool recover) {
    if (!ltr)
      return;
    int best = confirmed(acked);
    if (recover && best >= 0) {
      p.ltrUseFrames = 1;
      p.ltrUseFrameBitmap = 1u << best;
      return;
    }
    // A single-slot device keeps its original anchor. With two slots
    // rotate only after cumulative confirmation of the previous mark.
    if (marks[0] > acked || marks[1] > acked)
      return;
    if (best < 0 || (slots > 1 && generation - marks[best] >= init.frameRateNum * 2)) {
      unsigned slot = best == 0 ? 1 : 0;
      if (spent[slot])
        return;
      p.ltrMarkFrame = 1;
      p.ltrMarkFrameIdx = slot;
    }
  }
  size_t encode(const VideoSettings &s, uint8_t *dst, size_t cap, uint8_t *qp) {
    bool recover = s.refresh, reset = s.reset;
    pending.erase(std::remove_if(pending.begin(), pending.end(),
                                 [&s](auto f) { return f.first <= s.acked; }), pending.end());
    // A cut invalidates the entire abandoned chain. Marking an LTR as
    // usable alone does not prohibit a short-term prediction from it.
    if (reset || unsent) {
      for (unsigned i = 0; i < 2; ++i)
        if (marks[i] > s.acked)
          forget(i);
      recover = !unsent && frames && confirmed(s.acked) >= 0;
      if (recover && !pending.empty()) {
        recover = invalidate &&
          api.nvEncInvalidateRefFrames(session, pending.front().second) == NV_ENC_SUCCESS;
      }
      pending.clear();
      reset = !recover;
    }
    const bool key = !frames || reset;
    if (key)
      marks[0] = marks[1] = spent[0] = spent[1] = 0;
    auto current = config.rcParams.averageBitRate;
    // Each reconfigure costs time and refills the VBV, so follow small rate moves only
    // once they add up to a tenth. At a user's limit the engine asks for an eighth less
    // until the lead is back: with a quarter that got here late or never, and pictures
    // queued. With a tenth the next pictures are about 12% smaller.
    // HEVC's fastest preset takes half the time (1.4 for 2.7 ms at 1080p on a 4090) and about 4%
    // more data. AV1 gains half as much time and pays 8 to 29%, so it never changes.
    const bool quick = s.quick && !av1;
    if (fast != quick || init.frameRateNum != s.hz || bool(s.frame_limit) != bool(frameLimit) ||
        s.max_qp != ceiling || s.min_qp != floor || s.bps > current / 10. * 11 || s.bps < current / 10. * 9) {
      init.frameRateNum = s.hz;
      fast = quick;
      init.presetGUID = fast ? NV_ENC_PRESET_P1_GUID : NV_ENC_PRESET_P4_GUID;
      frameLimit = s.frame_limit;
      ceiling = s.max_qp;
      floor = s.min_qp;
      rate(s.bps, s.min_qp, s.vbv_bits);
      NV_ENC_RECONFIGURE_PARAMS change = {};
      change.version = NV_ENC_RECONFIGURE_PARAMS_VER;
      change.reInitEncodeParams = init;
      NV(ReconfigureEncoder, &change);
    }
    NV_ENC_MAP_INPUT_RESOURCE map = {};
    map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
    map.registeredResource = registered;
    NV(MapInputResource, &map);
    NV_ENC_PIC_PARAMS p = {};
    p.version = NV_ENC_PIC_PARAMS_VER;
    p.inputBuffer = map.mappedResource;
    p.bufferFmt = map.mappedBufferFmt;
    p.outputBitstream = output;
    p.inputWidth = init.encodeWidth;
    p.inputHeight = init.encodeHeight;
    p.inputTimeStamp = s.pts;
    p.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
    if (key)
      p.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
    if (av1)
      references(p.codecPicParams.av1PicParams, s.generation, s.acked, recover);
    else
      references(p.codecPicParams.hevcPicParams, s.generation, s.acked, recover);
    auto rc = api.nvEncEncodePicture(session, &p);
    if (rc != NV_ENC_SUCCESS) {
      api.nvEncUnmapInputResource(session, map.mappedResource);
      check(rc, "EncodePicture");
    }
    NV_ENC_LOCK_BITSTREAM data = {};
    data.version = NV_ENC_LOCK_BITSTREAM_VER;
    data.outputBitstream = output;
    rc = api.nvEncLockBitstream(session, &data);
    size_t n = data.bitstreamSizeInBytes;
    if (rc == NV_ENC_SUCCESS) {
      if (n <= cap)
        memcpy(dst, data.bitstreamBufferPtr, n);
      *qp = data.frameAvgQP;
      // Capability is only a hint. Trust the actual bitstream metadata.
      if (data.ltrFrame && data.ltrFrameIdx < slots)
        marks[data.ltrFrameIdx] = s.generation;
      ++frames;
      NV(UnlockBitstream, output);
    }
    NV(UnmapInputResource, map.mappedResource);
    check(rc, "LockBitstream");
    unsent = false;
    // VBV bounds average decoder occupancy, not the size of each AU.
    // Drop only before transmission, invalidate its reference and retry
    // with less source detail. Never truncate or reference unsent bytes.
    if (s.frame_limit && n + 64 > s.frame_limit) {
      for (unsigned i = 0; i < 2; ++i)
        if (marks[i] == s.generation)
          forget(i);
      // Nothing can follow a keyframe that was never sent.
      unsent = key || !invalidate || api.nvEncInvalidateRefFrames(session, s.pts) != NV_ENC_SUCCESS;
      return SIZE_MAX;
    }
    pending.emplace_back(s.generation,s.pts);
    return n;
  }
#undef NV
};
