// H.264 on the processor (software.h) with the encoder that is part of Windows. Nothing is shipped.
#pragma once
#include "note.h"
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string>
#include <thread>
#include <windows.h>
#include <codecapi.h>
#include <icodecapi.h>
#include <mfapi.h>
#include <mferror.h>
#include <mftransform.h>
#include <wrl/client.h>
#include "software.h"

struct WindowsH264 final : Software {
  template <class T> using Com = Microsoft::WRL::ComPtr<T>;
  Com<IMFTransform> encoder;
  Com<ICodecAPI> options;
  Com<IMFSample> in, out;
  bool first = true, refuses = false;

  // Loaded when needed: Windows N and Server have no Media Foundation until somebody adds it,
  // and the host must start there too if there is a graphics card.
  template <class F> static F *symbol(const char *name) {
    static HMODULE so = LoadLibraryExW(L"mfplat.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    auto f = so ? reinterpret_cast<F *>(reinterpret_cast<void *>(GetProcAddress(so, name))) : nullptr;
    if (!f) throw std::runtime_error("No graphics card here encodes video. To let the processor do it, add Windows' Media Feature Pack (Settings, Optional features)");
    return f;
  }
  static void ok(HRESULT rc, const char *what) {
    if (SUCCEEDED(rc)) return;
    char text[64];
    snprintf(text, sizeof text, "Windows' H.264 encoder: %s %08lx", what, rc);
    throw std::runtime_error(text);
  }
  void set(const GUID &id, unsigned v, const char *name, bool must = true) {
    VARIANT value{};
    value.vt = VT_UI4, value.ulVal = v;
    if (id == CODECAPI_AVLowLatencyMode || id == CODECAPI_AVEncH264CABACEnable) value.vt = VT_BOOL, value.boolVal = v ? VARIANT_TRUE : VARIANT_FALSE;
    auto rc = options->SetValue(&id, &value);
    if (must) ok(rc, name);
    else if (FAILED(rc)) note("Windows' H.264 encoder leaves %s as it is: %08lx\n", name, rc);
  }
  static Com<IMFSample> sample(size_t bytes) {
    Com<IMFSample> s;
    Com<IMFMediaBuffer> b;
    ok(symbol<decltype(MFCreateSample)>("MFCreateSample")(&s), "sample");
    ok(symbol<decltype(MFCreateMemoryBuffer)>("MFCreateMemoryBuffer")(bytes, &b), "buffer");
    ok(s->AddBuffer(b.Get()), "buffer");
    return s;
  }
  Com<IMFMediaType> type(const GUID &format) {
    Com<IMFMediaType> t;
    ok(symbol<decltype(MFCreateMediaType)>("MFCreateMediaType")(&t), "type");
    t->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
    t->SetGUID(MF_MT_SUBTYPE, format);
    t->SetUINT64(MF_MT_FRAME_SIZE, uint64_t(w) << 32 | h);
    t->SetUINT64(MF_MT_FRAME_RATE, 60ull << 32 | 1);
    t->SetUINT64(MF_MT_PIXEL_ASPECT_RATIO, 1ull << 32 | 1);
    t->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    // BT.709, limited range.
    t->SetUINT32(MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709);
    t->SetUINT32(MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709);
    t->SetUINT32(MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709);
    t->SetUINT32(MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235);
    return t;
  }
  WindowsH264(unsigned width, unsigned height) : Software(width, height, true) {
    static const HRESULT media = symbol<decltype(MFStartup)>("MFStartup")(MF_VERSION, MFSTARTUP_LITE);
    ok(media, "start");
    constexpr GUID id{0x6ca50344, 0x051a, 0x4ded, {0x97, 0x79, 0xa4, 0x33, 0x05, 0x16, 0x5e, 0x35}}; // CLSID_CMSH264EncoderMFT
    ok(CoCreateInstance(id, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&encoder)), "create");
    ok(encoder.As(&options), "options");
    set(CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_Quality, "constant QP");
    set(CODECAPI_AVLowLatencyMode, 1, "low delay"); // one picture in, one out, a slice for each thread
    set(CODECAPI_AVEncMPVDefaultBPictureCount, 0, "no B pictures", false);
    set(CODECAPI_AVEncMPVGOPSize, 0x7fffffff, "one key picture", false);
    set(CODECAPI_AVEncCommonQualityVsSpeed, 0, "speed", false);
    unsigned threads = std::clamp(int(std::thread::hardware_concurrency()) - 1, 1, 8); // a core stays free
    set(CODECAPI_AVEncNumWorkerThreads, threads, "threads", false);
    qp(30);
    auto coded = type(MFVideoFormat_H264), raw = type(MFVideoFormat_NV12);
    coded->SetUINT32(MF_MT_AVG_BITRATE, 10000000);
    coded->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High);
    ok(encoder->SetOutputType(0, coded.Get(), 0), "size");
    set(CODECAPI_AVEncH264CABACEnable, 1, "CABAC", false);
    ok(encoder->SetInputType(0, raw.Get(), 0), "picture type");
    MFT_OUTPUT_STREAM_INFO info{};
    ok(encoder->GetOutputStreamInfo(0, &info), "stream");
    if (!(info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES)) out = sample(std::max<size_t>(info.cbSize, planes.size() * 2));
    in = sample(planes.size());
    ok(encoder->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0), "begin");
    note("The processor encodes: Windows' H.264 encoder, %ux%u, %u threads\n", w, h, threads);
    live_encoder("Windows' H.264 encoder on the processor");
  }
  // The QP of I, P and B pictures, 16 bits each.
  void qp(int q) {
    VARIANT value{};
    value.vt = VT_UI8;
    value.ullVal = uint64_t(q) | uint64_t(q) << 16 | uint64_t(q) << 32;
    if (!refuses && FAILED(options->SetValue(&CODECAPI_AVEncVideoEncodeFrameTypeQP, &value))) refuses = true;
    if (!refuses) return;
    value.ullVal = q;
    ok(options->SetValue(&CODECAPI_AVEncVideoEncodeQP, &value), "QP");
  }
  size_t picture(bool key, int q, uint64_t pts, uint8_t *dst, size_t cap) override {
    qp(q);
    if (key && !first) set(CODECAPI_AVEncVideoForceKeyFrame, 1, "key picture");
    Com<IMFMediaBuffer> b;
    BYTE *p;
    ok(in->GetBufferByIndex(0, &b), "buffer");
    ok(b->Lock(&p, nullptr, nullptr), "lock");
    memcpy(p, planes.data(), planes.size());
    b->Unlock();
    b->SetCurrentLength(planes.size());
    in->SetSampleTime(pts / 100);
    in->SetSampleDuration(166667);
    ok(encoder->ProcessInput(0, in.Get(), 0), "input");
    first = false;
    size_t n = 0;
    for (;;) {
      if (out) {
        ok(out->GetBufferByIndex(0, b.ReleaseAndGetAddressOf()), "buffer");
        b->SetCurrentLength(0);
      }
      MFT_OUTPUT_DATA_BUFFER o{0, out.Get(), 0, nullptr};
      DWORD status;
      auto rc = encoder->ProcessOutput(0, 1, &o, &status);
      if (o.pEvents) o.pEvents->Release();
      if (rc == MF_E_TRANSFORM_NEED_MORE_INPUT) break;
      ok(rc, "output");
      Com<IMFSample> got = o.pSample;
      if (!out) o.pSample->Release();
      ok(got->ConvertToContiguousBuffer(b.ReleaseAndGetAddressOf()), "output");
      DWORD size;
      ok(b->Lock(&p, nullptr, &size), "lock");
      if (n + size <= cap) memcpy(dst + n, p, size);
      b->Unlock();
      n += size;
    }
    if (!n || n > cap) throw std::runtime_error("Windows' H.264 encoder: a picture of " + std::to_string(n) + " bytes");
    return n;
  }
};
