// HEVC on Intel and AMD GPUs through libva, loaded at run time. One picture in, one unit out.
// A 10th generation Intel laptop chip takes 6.6 ms for a 1920x1080 picture.
#pragma once
#include "note.h"
#include <dlfcn.h>
#include <fcntl.h>
#include <string>
#include <unistd.h>
#include <va/va.h>
#include <va/va_drm.h>
#include <va/va_enc_hevc.h>
#include <va/va_vpp.h>
#include "../windows/hevc.h"

#define VA(name) reinterpret_cast<decltype(&va##name)>(dlsym(Gpu::library(), "va" #name))
// The first GPU that can encode this. Closing it frees everything made on it.
struct Gpu {
  int fd = -1;
  VADisplay va = nullptr;
  VAEntrypoint entry{};
  static constexpr VAEntrypoint ENCODE[]{VAEntrypointEncSlice, VAEntrypointEncSliceLP};
  static void *library() {
    static auto so = dlopen("libva-drm.so.2", RTLD_NOW); // brings in libva.so.2
    return so;
  }
  explicit Gpu(VAProfile profile) {
    for (int i = 128; i < 136 && library(); ++i, close()) {
      fd = open(("/dev/dri/renderD" + std::to_string(i)).c_str(), O_RDWR | O_CLOEXEC);
      int n = 0;
      if (fd < 0 || !(va = VA(GetDisplayDRM)(fd)) || VA(Initialize)(va, &n, &n)) continue;
      std::vector<VAEntrypoint> all(VA(MaxNumEntrypoints)(va));
      if (VA(QueryConfigEntrypoints)(va, profile, all.data(), &n)) continue;
      auto it = std::find_first_of(all.begin(), all.begin() + n, std::begin(ENCODE), std::end(ENCODE));
      if (it == all.begin() + n) continue;
      entry = *it;
      return;
    }
    throw std::runtime_error(std::string("No GPU here encodes ") + (profile == VAProfileHEVCMain ? "HEVC" : "H.264") + " through VA-API");
  }
  static void check(VAStatus s, const char *op) {
    if (s == VA_STATUS_SUCCESS) return;
    fprintf(stderr, "%s: VA-API %s\n", op, VA(ErrorStr)(s));
    throw std::runtime_error(op);
  }
  ~Gpu() { close(); }
  void close() {
    if (va) VA(Terminate)(va);
    if (fd >= 0) ::close(fd);
    va = nullptr, fd = -1;
  }
};

struct Vaapi final : Gpu, Hevc {
  unsigned ctus;
  VAConfigID config = VA_INVALID_ID;
  VAContextID context = VA_INVALID_ID, convert = VA_INVALID_ID;
  VASurfaceID surfaces[KEPT + 2]{}; // and the one being written, then the source
  VASurfaceID screen = VA_INVALID_ID; // the source as captured
  VABufferID coded = VA_INVALID_ID;
  std::vector<VABufferID> buffers;
  VAConfigAttribValEncHEVCFeatures can{};
  VAConfigAttribValEncHEVCBlockSizes size{};
  bool twoLists = false, mesa = false;

#define CALL(name, ...) check(VA(name)(va, __VA_ARGS__), #name)
  unsigned attribute(VAConfigAttribType type) {
    VAConfigAttrib a{type, 0};
    CALL(GetConfigAttributes, VAProfileHEVCMain, entry, &a, 1);
    return a.value == VA_ATTRIB_NOT_SUPPORTED ? 0 : a.value;
  }
  Vaapi(unsigned width, unsigned height) : Gpu(VAProfileHEVCMain), Hevc(width, height) {
    can.value = attribute(VAConfigAttribEncHEVCFeatures);
    size.value = attribute(VAConfigAttribEncHEVCBlockSizes);
    if (!size.value) { // Drivers that do not say take these.
      can.bits.amp = 1;
      size.bits.log2_max_coding_tree_block_size_minus3 = 2;
      size.bits.log2_max_luma_transform_block_size_minus2 = 3;
      size.bits.max_max_transform_hierarchy_depth_inter = size.bits.max_max_transform_hierarchy_depth_intra = 3;
    }
    blocks = {size.bits.log2_min_luma_coding_block_size_minus3, size.bits.log2_max_coding_tree_block_size_minus3,
              size.bits.log2_min_luma_transform_block_size_minus2, size.bits.log2_max_luma_transform_block_size_minus2,
              size.bits.max_max_transform_hierarchy_depth_inter, size.bits.max_max_transform_hierarchy_depth_intra,
              can.bits.amp != 0, can.bits.sao != 0};
    twoLists = attribute(VAConfigAttribPredictionDirection) & VA_PREDICTION_DIRECTION_BI_NOT_EMPTY;
    mesa = strstr(VA(QueryVendorString)(va), "Mesa");
    unsigned ctu = 8 << blocks.max;
    VAConfigAttrib a[]{{VAConfigAttribRTFormat, VA_RT_FORMAT_YUV420},
                       {VAConfigAttribRateControl, VA_RC_CQP},
                       {VAConfigAttribEncPackedHeaders, VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_SLICE}};
    CALL(CreateConfig, VAProfileHEVCMain, entry, a, 3, &config);
    unsigned n = 0;
    CALL(QuerySurfaceAttributes, config, nullptr, &n);
    std::vector<VASurfaceAttrib> all(n);
    CALL(QuerySurfaceAttributes, config, all.data(), &n);
    Range x{w}, y{h};
    x.block = y.block = std::max(16, 8 << blocks.min); // Gen9 hangs on 8 and does not report it
    for (auto &a : all) {
      unsigned v = a.value.value.i;
      if (a.type == VASurfaceAttribMinWidth) x.min = v;
      if (a.type == VASurfaceAttribMaxWidth) x.max = v;
      if (a.type == VASurfaceAttribMinHeight) y.min = v;
      if (a.type == VASurfaceAttribMaxHeight) y.max = v;
      if (a.type == 10) x.block = std::max(x.block, 1u << (v & 15)), y.block = std::max(y.block, 1u << (v >> 4 & 15)); // VASurfaceAttribAlignmentSize, newer than some headers
    }
    cw = x.coded(), ch = y.coded();
    ctus = ((cw + ctu - 1) / ctu) * ((ch + ctu - 1) / ctu);
    CALL(CreateSurfaces, VA_RT_FORMAT_YUV420, cw, ch, surfaces, KEPT + 2, nullptr, 0);
    CALL(CreateContext, config, cw, ch, VA_PROGRESSIVE, surfaces, KEPT + 2, &context);
    VASurfaceAttrib bgrx{VASurfaceAttribPixelFormat, VA_SURFACE_ATTRIB_SETTABLE, {VAGenericValueTypeInteger, {VA_FOURCC_BGRX}}};
    CALL(CreateSurfaces, VA_RT_FORMAT_RGB32, cw, ch, &screen, 1, &bgrx, 1);
    CALL(CreateConfig, VAProfileNone, VAEntrypointVideoProc, nullptr, 0, &config);
    CALL(CreateContext, config, cw, ch, VA_PROGRESSIVE, &surfaces[KEPT + 1], 1, &convert);
    CALL(CreateBuffer, context, VAEncCodedBufferType, cw * ch * 3 / 2 + 65536, 1, nullptr, &coded);
    note("VA-API HEVC %ux%u, %s\n", w, h, VA(QueryVendorString)(va));
    live_encoder((std::string("VA-API ") + VA(QueryVendorString)(va)).c_str());
  }

  template <class T> void add(VAContextID to, VABufferType type, T *data, unsigned bytes = sizeof(T)) {
    buffers.emplace_back();
    CALL(CreateBuffer, to, type, bytes, 1, (void *)data, &buffers.back());
  }
  void packed(unsigned type, Bits &b) {
    VAEncPackedHeaderParameterBuffer p{type, b.count, 1, {}};
    add(context, VAEncPackedHeaderParameterBufferType, &p);
    add(context, VAEncPackedHeaderDataBufferType, b.out.data(), b.out.size());
  }
  void parameters() {
    VAEncSequenceParameterBufferHEVC s{};
    s.general_profile_idc = 1;
    s.general_level_idc = idc();
    s.intra_period = s.intra_idr_period = 1 << 30;
    s.ip_period = 1;
    s.pic_width_in_luma_samples = cw;
    s.pic_height_in_luma_samples = ch;
    s.seq_fields.bits.chroma_format_idc = 1;
    s.seq_fields.bits.amp_enabled_flag = blocks.amp;
    s.seq_fields.bits.sample_adaptive_offset_enabled_flag = blocks.sao;
    s.seq_fields.bits.low_delay_seq = 1;
    s.log2_min_luma_coding_block_size_minus3 = blocks.min;
    s.log2_diff_max_min_luma_coding_block_size = blocks.max - blocks.min;
    s.log2_min_transform_block_size_minus2 = blocks.small;
    s.log2_diff_max_min_transform_block_size = blocks.large - blocks.small;
    s.max_transform_hierarchy_depth_inter = blocks.inter;
    s.max_transform_hierarchy_depth_intra = blocks.intra;
    add(context, VAEncSequenceParameterBufferType, &s);

    Bits b = sequence();
    b.nal(34).ue(0).ue(0).u(7, 0).ue(0).ue(0).ue(0).u(1, 0).u(1, can.bits.transform_skip != 0);
    b.u(1, 0).ue(0).ue(0).u(10, 0).ue(0).u(2, 0).end();
    packed(VAEncPackedHeaderSequence, b);
  }
  // Copy the picture to the GPU, which converts it to BT.709 limited NV12.
  void upload(const uint8_t *pixels, size_t stride) {
    VAImage image;
    uint8_t *p;
    CALL(DeriveImage, screen, &image);
    CALL(MapBuffer, image.buf, (void **)&p);
    for (unsigned y = 0; y < ch; ++y) { // repeating the edge out to whole blocks
      auto from = (const uint32_t *)(pixels + std::min(y, h - 1) * stride);
      auto to = (uint32_t *)(p + image.offsets[0] + y * image.pitches[0]);
      std::fill_n(std::copy_n(from, w, to), cw - w, from[w - 1]);
    }
    CALL(UnmapBuffer, image.buf);
    CALL(DestroyImage, image.image_id);
    VAProcPipelineParameterBuffer v{};
    v.surface = screen;
    v.surface_color_standard = v.output_color_standard = VAProcColorStandardBT709; // or Mesa bends the midtones from sRGB
    v.output_color_properties.color_range = VA_SOURCE_RANGE_REDUCED;
    add(convert, VAProcPipelineParameterBufferType, &v);
    submit(convert);
  }
  void submit(VAContextID on) {
    CALL(BeginPicture, on, surfaces[KEPT + 1]);
    CALL(RenderPicture, on, buffers.data(), buffers.size());
    CALL(EndPicture, on);
    for (auto id : buffers) VA(DestroyBuffer)(va, id);
    buffers.clear();
  }

  size_t encode(const uint8_t *pixels, size_t stride, const VideoSettings &s, uint8_t *dst, size_t cap, uint8_t *used) {
    upload(pixels, stride);
    return Hevc::encode(s, dst, cap, used);
  }
  size_t picture(const Picture &now, bool key, int qp, uint8_t *dst, size_t cap) override {
    if (key) parameters();
    const VAPictureHEVC none{VA_INVALID_ID, 0, VA_PICTURE_HEVC_INVALID, {}};
    VAEncPictureParameterBufferHEVC p{};
    p.decoded_curr_pic = {surfaces[now.slot], now.poc, 0, {}};
    std::fill_n(p.reference_frames, 15, none);
    // Everything kept, nearest first, or Mesa drops it. Only the first is predicted from.
    auto ref = p.reference_frames;
    for (auto k = kept.rbegin(); k != kept.rend(); ++k)
      *ref++ = {surfaces[k->slot], k->poc, k == kept.rbegin() ? VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE : 0u, {}};
    p.coded_buf = coded;
    p.collocated_ref_pic_index = 0xff;
    p.pic_init_qp = 26;
    p.nal_unit_type = key ? 19 : 1;
    p.pic_fields.bits.idr_pic_flag = key;
    p.pic_fields.bits.coding_type = key ? 1 : 2;
    p.pic_fields.bits.reference_pic_flag = 1;
    p.pic_fields.bits.transform_skip_enabled_flag = can.bits.transform_skip != 0;
    VAEncSliceParameterBufferHEVC l{};
    l.num_ctu_in_slice = ctus;
    l.slice_qp_delta = qp - 26;
    if (mesa && !key) {
      // AMD firmware before 1.29 codes every picture at the QP of the last intra slice Mesa was
      // told about. So describe one, then replace it with the real picture.
      p.pic_fields.bits.coding_type = 1, l.slice_type = 2;
      add(context, VAEncPictureParameterBufferType, &p);
      add(context, VAEncSliceParameterBufferType, &l);
      p.pic_fields.bits.coding_type = 2;
    }
    add(context, VAEncPictureParameterBufferType, &p);
    struct { VAEncMiscParameterType type; VAEncMiscParameterBufferQualityLevel fastest; } speed{VAEncMiscParameterTypeQualityLevel, {7, {}}};
    if (key) add(context, VAEncMiscParameterBufferType, &speed);

    l.slice_type = key ? 2 : twoLists ? 0 : 1;
    std::fill_n(l.ref_pic_list0, 15, none);
    std::fill_n(l.ref_pic_list1, 15, none);
    l.ref_pic_list0[0] = p.reference_frames[0];
    if (twoLists) l.ref_pic_list1[0] = p.reference_frames[0];
    l.max_num_merge_cand = 5;
    l.slice_fields.bits.last_slice_of_pic_flag = 1;
    l.slice_fields.bits.slice_sao_luma_flag = l.slice_fields.bits.slice_sao_chroma_flag = blocks.sao;
    Bits b;
    b.nal(p.nal_unit_type).u(1, 1);
    if (key) b.u(1, 0);
    b.ue(0).ue(l.slice_type);
    if (!key) {
      b.u(16, now.poc & 0xffff).u(1, 0).ue(kept.size()).ue(0);
      int from = now.poc;
      for (auto k = kept.rbegin(); k != kept.rend(); from = k++->poc)
        b.ue(from - k->poc - 1).u(1, k == kept.rbegin());
    }
    if (blocks.sao) b.u(2, 3);
    if (!key) b.u(1, 0).u(twoLists, 0).ue(0);
    b.se(l.slice_qp_delta).end();
    packed(VAEncPackedHeaderSlice, b);
    add(context, VAEncSliceParameterBufferType, &l);

    submit(context);
    CALL(SyncSurface, surfaces[KEPT + 1]);
    VACodedBufferSegment *part;
    CALL(MapBuffer, coded, (void **)&part);
    bool broken = part->status & VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK;
    size_t n = 0;
    for (; part; n += part->size, part = static_cast<VACodedBufferSegment *>(part->next))
      if (n + part->size <= cap) memcpy(dst + n, part->buf, part->size);
    CALL(UnmapBuffer, coded);
    if (broken || !n) throw std::runtime_error("VA-API picture");
    return n;
  }
#undef CALL
#undef VA
};
