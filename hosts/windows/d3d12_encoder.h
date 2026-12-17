// HEVC on AMD and Intel GPUs under Windows, through D3D12 Video Encode. One picture in, one
// unit out. The driver writes the slices. Their layout depends on the VPS, SPS and PPS being
// the ones Microsoft's specification names, so those are written here.
#include "note.h"
#include <cstdio>
#include <cstring>
#include <d3d11.h>
#include <d3d12.h>
#include <d3d12video.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include "hevc.h"
#include "adapter.h"

struct D3d12 final : Hevc {
  template <class T> using Com = Microsoft::WRL::ComPtr<T>;
  using Resource = Com<ID3D12Resource>;
  // What a list touches and how. Everything rests in COMMON between lists.
  struct Use {
    ID3D12Resource *what;
    D3D12_RESOURCE_STATES state;
    int slot = -1; // one kept picture, or all there is
  };
  using Uses = std::vector<Use>;
  // Work on the queues runs in the order submitted, one list a picture on each.
  template <class List> struct Queue {
    Com<ID3D12CommandQueue> queue;
    Com<ID3D12CommandAllocator> memory;
    Com<List> list;
  };
  static constexpr auto HEVC = D3D12_VIDEO_ENCODER_CODEC_HEVC;
  Com<ID3D12Device> device;
  std::string card; // the adapter's own name, for the session logs
  Com<ID3D12Fence> fence;
  UINT64 submitted = 0;
  int told = -1; // the QP the driver last heard of
  Queue<ID3D12VideoProcessCommandList> convert;
  Queue<ID3D12VideoEncodeCommandList2> encoding;
  Com<ID3D12VideoProcessor> processor;
  Com<ID3D12VideoEncoder> encoder;
  Com<ID3D12VideoEncoderHeap> heap;
  Resource screen; // the source as captured, BGRA: the caller's own texture
  Resource source, stream, layout, report;
  Resource pictures; // KEPT + 1 of them in one array: AMD takes nothing else
  D3D12_VIDEO_ENCODER_PROFILE_HEVC main = D3D12_VIDEO_ENCODER_PROFILE_HEVC_MAIN;
  D3D12_VIDEO_ENCODER_PROFILE_DESC profile{sizeof main, {}};
  D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC config{};
  D3D12_VIDEO_ENCODER_SEQUENCE_GOP_STRUCTURE_HEVC endless{0, 1, 12}; // one keyframe, then P pictures
  D3D12_VIDEO_ENCODER_LEVEL_TIER_CONSTRAINTS_HEVC tier{idc() > 156 ? D3D12_VIDEO_ENCODER_LEVELS_HEVC_62 : D3D12_VIDEO_ENCODER_LEVELS_HEVC_52,
                                                       D3D12_VIDEO_ENCODER_TIER_HEVC_MAIN};
  const D3D12_VIDEO_ENCODER_PICTURE_RESOLUTION_DESC size{w, h};

  static inline bool trace = false; // the test program names every call
  static void check(HRESULT hr, const char *op) {
    if (trace) fprintf(stderr, "  %08lx %s\n", hr, op);
    if (SUCCEEDED(hr)) return;
    fprintf(stderr, "%s: D3D12 %08lx\n", op, hr);
    throw std::runtime_error(op);
  }
  // A texture, or with no format a buffer. What we read back is ordinary cached memory, as
  // Windows' own readback memory may not change state.
  Resource make(DXGI_FORMAT format, UINT64 width, UINT height = 1, UINT16 slots = 1, bool read = false) {
    D3D12_HEAP_PROPERTIES memory{D3D12_HEAP_TYPE_DEFAULT, {}, {}, 0, 0};
    if (read) memory = {D3D12_HEAP_TYPE_CUSTOM, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_MEMORY_POOL_L0, 0, 0};
    D3D12_RESOURCE_DESC d{format ? D3D12_RESOURCE_DIMENSION_TEXTURE2D : D3D12_RESOURCE_DIMENSION_BUFFER, 0, width, height, slots, 1, format, {1, 0},
                          format ? D3D12_TEXTURE_LAYOUT_UNKNOWN : D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                          slots > 1 ? D3D12_RESOURCE_FLAG_VIDEO_ENCODE_REFERENCE_ONLY | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE : D3D12_RESOURCE_FLAG_NONE};
    Resource r;
    check(device->CreateCommittedResource(&memory, D3D12_HEAP_FLAG_NONE, &d, D3D12_RESOURCE_STATE_COMMON, nullptr, IID_PPV_ARGS(&r)), "CreateCommittedResource");
    return r;
  }
  template <class List> void open(Queue<List> &q, D3D12_COMMAND_LIST_TYPE type) {
    D3D12_COMMAND_QUEUE_DESC d{type, 0, D3D12_COMMAND_QUEUE_FLAG_NONE, 0};
    check(device->CreateCommandQueue(&d, IID_PPV_ARGS(&q.queue)), "CreateCommandQueue");
    check(device->CreateCommandAllocator(type, IID_PPV_ARGS(&q.memory)), "CreateCommandAllocator");
    check(device->CreateCommandList(0, type, q.memory.Get(), nullptr, IID_PPV_ARGS(&q.list)), "CreateCommandList");
    check(q.list->Close(), "Close");
  }
  template <class List> static void become(List &list, const Uses &uses, bool back = false) {
    std::vector<D3D12_RESOURCE_BARRIER> all;
    for (auto [r, state, slot] : uses) for (unsigned plane = 0; plane < (slot < 0 ? 1 : 2); ++plane) {
      D3D12_RESOURCE_BARRIER b{};
      b.Transition = {r, slot < 0 ? D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES : slot + plane * (KEPT + 1), D3D12_RESOURCE_STATE_COMMON, state};
      if (back) std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
      all.push_back(b);
    }
    list->ResourceBarrier(all.size(), all.data());
  }
  // Record a list with everything it uses in the right state, and start it after the one before.
  template <class List> void submit(Queue<List> &q, const char *what, Uses uses, auto record) {
    check(q.memory->Reset(), "Allocator");
    if constexpr (requires { q.list->Reset(q.memory.Get(), nullptr); }) check(q.list->Reset(q.memory.Get(), nullptr), "Reset");
    else check(q.list->Reset(q.memory.Get()), "Reset");
    become(q.list, uses);
    record(q.list.Get());
    become(q.list, uses, true);
    check(q.list->Close(), what);
    check(q.queue->Wait(fence.Get(), submitted), "Wait");
    ID3D12CommandList *one = q.list.Get();
    q.queue->ExecuteCommandLists(1, &one);
    check(q.queue->Signal(fence.Get(), ++submitted), "Signal");
  }
  // Windows resets a hung GPU, which ends this wait too.
  void finish() {
    check(fence->SetEventOnCompletion(submitted, nullptr), "Fence");
    check(device->GetDeviceRemovedReason(), "GPU");
  }

  // The first block sizes this GPU takes for a whole stream of this size, finest first.
  // Asked, never assumed: the driver may pass on a size it cannot code and hang.
  void choose(ID3D12VideoDevice3 *video) {
    for (int max : {3, 2, 1}) for (int min : {0, 1}) for (UCHAR depth : {4, 3, 2, 1, 0}) {
      if (min > max || depth > max + 1) continue;
      D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT_HEVC can{};
      can.MinLumaCodingUnitSize = D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_CUSIZE(min);
      can.MaxLumaCodingUnitSize = D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_CUSIZE(max);
      can.MaxLumaTransformUnitSize = max > 1 ? D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_TUSIZE_32x32 : D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_TUSIZE_16x16;
      can.max_transform_hierarchy_depth_inter = can.max_transform_hierarchy_depth_intra = depth;
      D3D12_FEATURE_DATA_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT one{0, HEVC, profile, FALSE, {sizeof can, {}}};
      one.CodecSupportLimits.pHEVCSupport = &can;
      if (FAILED(video->CheckFeatureSupport(D3D12_FEATURE_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT, &one, sizeof one)) || !one.IsSupported) continue;
      blocks = {unsigned(min), unsigned(max), 0, unsigned(can.MaxLumaTransformUnitSize), depth, depth,
                bool(can.SupportFlags & (D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT_HEVC_FLAG_ASYMETRIC_MOTION_PARTITION_SUPPORT |
                                         D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT_HEVC_FLAG_ASYMETRIC_MOTION_PARTITION_REQUIRED)),
                bool(can.SupportFlags & D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_SUPPORT_HEVC_FLAG_SAO_FILTER_SUPPORT)};
      auto flags = D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_FLAG_NONE;
      if (blocks.amp) flags |= D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_FLAG_USE_ASYMETRIC_MOTION_PARTITION;
      if (blocks.sao) flags |= D3D12_VIDEO_ENCODER_CODEC_CONFIGURATION_HEVC_FLAG_ENABLE_SAO_FILTER;
      config = {flags, can.MinLumaCodingUnitSize, can.MaxLumaCodingUnitSize, can.MinLumaTransformUnitSize, can.MaxLumaTransformUnitSize, depth, depth};

      D3D12_VIDEO_ENCODER_RATE_CONTROL_CQP qp{30, 30, 30};
      D3D12_FEATURE_DATA_VIDEO_ENCODER_RESOLUTION_SUPPORT_LIMITS limits{};
      auto out = main;
      auto level = tier;
      D3D12_FEATURE_DATA_VIDEO_ENCODER_SUPPORT s{};
      s.Codec = HEVC;
      s.InputFormat = DXGI_FORMAT_NV12;
      s.CodecConfiguration = {sizeof config, {}};
      s.CodecConfiguration.pHEVCConfig = &config;
      s.CodecGopSequence = {sizeof endless, {}};
      s.CodecGopSequence.pHEVCGroupOfPictures = &endless;
      s.RateControl = constant(qp);
      s.ResolutionsListCount = 1;
      s.pResolutionList = &size;
      s.MaxReferenceFramesInDPB = KEPT;
      s.SuggestedProfile = {sizeof out, {}};
      s.SuggestedProfile.pHEVCProfile = &out;
      s.SuggestedLevel = {sizeof level, {}};
      s.SuggestedLevel.pHEVCLevelSetting = &level;
      s.pResolutionDependentSupport = &limits;
      if (FAILED(video->CheckFeatureSupport(D3D12_FEATURE_VIDEO_ENCODER_SUPPORT, &s, sizeof s)) ||
          !(s.SupportFlags & D3D12_VIDEO_ENCODER_SUPPORT_FLAG_GENERAL_SUPPORT_OK) || level.Level > tier.Level) continue;
      tier = level; // the driver's own choice, for its memory
      cw = Range{w, 1, 8192, limits.SubregionBlockPixelsSize}.coded(), ch = Range{h, 1, 8192, limits.SubregionBlockPixelsSize}.coded();
      return;
    }
    throw std::runtime_error("This GPU does not encode " + std::to_string(w) + "x" + std::to_string(h) + " HEVC");
  }
  static D3D12_VIDEO_ENCODER_RATE_CONTROL constant(const D3D12_VIDEO_ENCODER_RATE_CONTROL_CQP &qp) {
    D3D12_VIDEO_ENCODER_RATE_CONTROL r{D3D12_VIDEO_ENCODER_RATE_CONTROL_MODE_CQP, D3D12_VIDEO_ENCODER_RATE_CONTROL_FLAG_NONE, {sizeof qp, {}}, {60, 1}};
    r.ConfigParams.pConfiguration_CQP = &qp;
    return r;
  }

  // Codes the top left of `picture`, a shared texture of `gpu`.
  D3d12(ID3D11Device *gpu, ID3D11Texture2D *picture, unsigned width, unsigned height) : Hevc(width, height) {
    profile.pHEVCProfile = &main;
    Com<IDXGIDevice> dxgi;
    Com<IDXGIAdapter> adapter;
    Com<IDXGIResource1> shared;
    HANDLE handle;
    check(gpu->QueryInterface(IID_PPV_ARGS(&dxgi)), "DXGI");
    check(dxgi->GetAdapter(&adapter), "GetAdapter");
    card = adapter_name(adapter.Get());
    check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)), "D3D12CreateDevice");
    Com<ID3D12VideoDevice3> video;
    check(device.As(&video), "D3D12 video encode");
    choose(video.Get());
    check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "CreateFence");
    open(convert, D3D12_COMMAND_LIST_TYPE_VIDEO_PROCESS);
    open(encoding, D3D12_COMMAND_LIST_TYPE_VIDEO_ENCODE);

    // BT.709, limited range, as the headers say. G22 on both sides leaves the midtones alone.
    D3D12_VIDEO_PROCESS_INPUT_STREAM_DESC from{};
    from.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    from.ColorSpace = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
    from.FrameRate = {60, 1};
    from.SourceSizeRange = from.DestinationSizeRange = {w, h, w, h};
    D3D12_VIDEO_PROCESS_OUTPUT_STREAM_DESC to{};
    to.Format = DXGI_FORMAT_NV12;
    to.ColorSpace = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
    to.FrameRate = {60, 1};
    check(video->CreateVideoProcessor(0, &to, 1, &from, IID_PPV_ARGS(&processor)), "CreateVideoProcessor");

    D3D12_VIDEO_ENCODER_DESC e{0, D3D12_VIDEO_ENCODER_FLAG_NONE, HEVC, profile, DXGI_FORMAT_NV12, {sizeof config, {}},
                               D3D12_VIDEO_ENCODER_MOTION_ESTIMATION_PRECISION_MODE_MAXIMUM};
    e.CodecConfiguration.pHEVCConfig = &config;
    check(video->CreateVideoEncoder(&e, IID_PPV_ARGS(&encoder)), "CreateVideoEncoder");
    D3D12_VIDEO_ENCODER_HEAP_DESC d{0, D3D12_VIDEO_ENCODER_HEAP_FLAG_NONE, HEVC, profile, {sizeof tier, {}}, 1, &size};
    d.EncodeLevel.pHEVCLevelSetting = &tier;
    check(video->CreateVideoEncoderHeap(&d, IID_PPV_ARGS(&heap)), "CreateVideoEncoderHeap");
    D3D12_FEATURE_DATA_VIDEO_ENCODER_RESOURCE_REQUIREMENTS need{0, HEVC, profile, DXGI_FORMAT_NV12, size, FALSE, 0, 0, 0};
    check(video->CheckFeatureSupport(D3D12_FEATURE_VIDEO_ENCODER_RESOURCE_REQUIREMENTS, &need, sizeof need), "Resource requirements");

    check(picture->QueryInterface(IID_PPV_ARGS(&shared)), "Shared texture");
    check(shared->CreateSharedHandle(nullptr, GENERIC_ALL, nullptr, &handle), "CreateSharedHandle");
    HRESULT opened = device->OpenSharedHandle(handle, IID_PPV_ARGS(&screen));
    CloseHandle(handle);
    check(opened, "OpenSharedHandle");
    source = make(DXGI_FORMAT_NV12, w, h);
    pictures = make(DXGI_FORMAT_NV12, w, h, KEPT + 1);
    stream = make(DXGI_FORMAT_UNKNOWN, cw * ch * 3 + 65536, 1, 1, true);
    layout = make(DXGI_FORMAT_UNKNOWN, need.MaxEncoderOutputMetadataBufferSize);
    report = make(DXGI_FORMAT_UNKNOWN, 65536, 1, 1, true);
    note("D3D12 HEVC %ux%u as %ux%u, blocks %d to %d, depth %u, AMP %d, SAO %d\n", w, h, cw, ch, 8 << blocks.min, 8 << blocks.max, blocks.inter,
            blocks.amp, blocks.sao);
    live_encoder((std::string("D3D12 ") + card).c_str());
  }
  ~D3d12() {
    if (fence) fence->SetEventOnCompletion(submitted, nullptr); // nothing may be freed in use
  }

  // Start converting the picture to the encoder's colours; the GPU must be
  // done drawing it. The host starts this before the shared engine compares
  // the picture, so the two overlap (about 2 ms of a 22 ms cycle at 1440p).
  void convertNow() {
    converted = true;
    submit(convert, "Colour conversion", {{screen.Get(), D3D12_RESOURCE_STATE_VIDEO_PROCESS_READ}, {source.Get(), D3D12_RESOURCE_STATE_VIDEO_PROCESS_WRITE}}, [&](auto list) {
      D3D12_VIDEO_PROCESS_INPUT_STREAM_ARGUMENTS in{};
      D3D12_VIDEO_PROCESS_OUTPUT_STREAM_ARGUMENTS out{};
      in.InputStream[0].pTexture2D = screen.Get();
      out.OutputStream[0].pTexture2D = source.Get();
      in.Transform.SourceRectangle = in.Transform.DestinationRectangle = out.TargetRectangle = {0, 0, LONG(w), LONG(h)};
      list->ProcessFrames(processor.Get(), &out, 1, &in);
    });
  }
  // The GPU must be done drawing the picture. The encode waits for the
  // conversion on the GPU (one fence, in submission order).
  size_t encode(const VideoSettings &s, uint8_t *dst, size_t cap, uint8_t *used) {
    if (!converted) convertNow();
    converted = false;
    return Hevc::encode(s, dst, cap, used);
  }
  bool converted = false;
  size_t picture(const Picture &now, bool key, int qp, uint8_t *dst, size_t cap) override {
    const auto READ = D3D12_RESOURCE_STATE_VIDEO_ENCODE_READ, WRITE = D3D12_RESOURCE_STATE_VIDEO_ENCODE_WRITE;
    Uses uses{{source.Get(), READ}, {pictures.Get(), WRITE, int(now.slot)}, {stream.Get(), WRITE}, {report.Get(), WRITE}};
    // Everything kept, nearest first. Only the first is predicted from. An empty list must be
    // null: Windows refuses the whole command list otherwise.
    ID3D12Resource *arrays[KEPT];
    D3D12_VIDEO_ENCODER_REFERENCE_PICTURE_DESCRIPTOR_HEVC refs[KEPT];
    UINT n = 0, first = 0, slots[KEPT];
    for (auto k = kept.rbegin(); k != kept.rend(); ++k, ++n) {
      arrays[n] = pictures.Get(), slots[n] = k->slot;
      refs[n] = {n, !n, FALSE, UINT(k->poc), 0};
      uses.push_back({pictures.Get(), READ, int(k->slot)});
    }
    D3D12_VIDEO_ENCODER_PICTURE_CONTROL_CODEC_DATA_HEVC p{};
    p.FrameType = key ? D3D12_VIDEO_ENCODER_FRAME_TYPE_HEVC_IDR_FRAME : D3D12_VIDEO_ENCODER_FRAME_TYPE_HEVC_P_FRAME;
    p.PictureOrderCountNumber = now.poc;
    p.List0ReferenceFramesCount = !key;
    p.pList0ReferenceFrames = key ? nullptr : &first;
    p.ReferenceFramesReconPictureDescriptorsCount = n;
    p.pReferenceFramesReconPictureDescriptors = n ? refs : nullptr;
    D3D12_VIDEO_ENCODER_RATE_CONTROL_CQP rate{UINT(qp), UINT(qp), UINT(qp)};
    D3D12_VIDEO_ENCODER_ENCODEFRAME_INPUT_ARGUMENTS in{};
    in.SequenceControlDesc.RateControl = constant(rate);
    // Without this AMD keeps the first QP for ever.
    if (told >= 0 && qp != told) in.SequenceControlDesc.Flags = D3D12_VIDEO_ENCODER_SEQUENCE_CONTROL_FLAG_RATE_CONTROL_CHANGE;
    told = qp;
    in.SequenceControlDesc.PictureTargetResolution = size;
    in.SequenceControlDesc.CodecGopSequence = {sizeof endless, {}};
    in.SequenceControlDesc.CodecGopSequence.pHEVCGroupOfPictures = &endless;
    in.PictureControlDesc.Flags = D3D12_VIDEO_ENCODER_PICTURE_CONTROL_FLAG_USED_AS_REFERENCE_PICTURE;
    in.PictureControlDesc.PictureControlCodecData = {sizeof p, {}};
    in.PictureControlDesc.PictureControlCodecData.pHEVCPicData = &p;
    in.PictureControlDesc.ReferenceFrames = {n, n ? arrays : nullptr, n ? slots : nullptr};
    in.pInputFrame = source.Get();
    D3D12_VIDEO_ENCODER_ENCODEFRAME_OUTPUT_ARGUMENTS out{{stream.Get(), 0}, {pictures.Get(), now.slot}, {layout.Get(), 0}};
    D3D12_VIDEO_ENCODER_RESOLVE_METADATA_INPUT_ARGUMENTS raw{HEVC, profile, DXGI_FORMAT_NV12, size, {layout.Get(), 0}};
    D3D12_VIDEO_ENCODER_RESOLVE_METADATA_OUTPUT_ARGUMENTS clear{{report.Get(), 0}};
    submit(encoding, "Encode", uses, [&](auto list) {
      become(list, {{layout.Get(), WRITE}});
      list->EncodeFrame(encoder.Get(), heap.Get(), &in, &out);
      become(list, {{layout.Get(), WRITE}}, true);
      become(list, {{layout.Get(), READ}});
      list->ResolveEncoderOutputMetadata(&raw, &clear);
      become(list, {{layout.Get(), READ}}, true);
    });
    finish();

    size_t head = 0;
    auto put = [&](const void *from, size_t bytes) {
      if (head + bytes <= cap) memcpy(dst + head, from, bytes);
      head += bytes;
    };
    if (key) {
      Bits b = sequence();
      b.nal(34).ue(0).ue(0).u(6, 0).u(1, 1).ue(0).ue(0).ue(0).u(2, 0).u(1, 1).ue(0).ue(0).ue(0);
      b.u(1, 1).u(5, 0).u(2, 3).u(2, 0).ue(0).ue(0).u(2, 0).ue(0).u(2, 0).end();
      put(b.out.data(), b.out.size());
    }
    D3D12_VIDEO_ENCODER_OUTPUT_METADATA *result;
    uint8_t *bytes;
    check(report->Map(0, nullptr, reinterpret_cast<void **>(&result)), "Map");
    auto done = *result;
    report->Unmap(0, nullptr);
    if (done.EncodeErrorFlags || !done.EncodedBitstreamWrittenBytesCount) {
      fprintf(stderr, "D3D12 picture: errors %llx\n", done.EncodeErrorFlags);
      throw std::runtime_error("D3D12 picture");
    }
    size_t size = done.EncodedBitstreamWrittenBytesCount;
    check(stream->Map(0, nullptr, reinterpret_cast<void **>(&bytes)), "Map");
    while (size && !bytes[size - 1]) --size; // AMD pads with zeros, which are not part of a picture
    put(bytes, size);
    stream->Unmap(0, nullptr);
    return head;
  }
};
