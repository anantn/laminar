// H.264 on a GPU without HEVC: an Intel chip before the 6th generation, or a newer one with the
// driver that Debian and Ubuntu install by default. The colours, the rate and the references are
// those of the processor's encoder (../windows/software.h): the chip only codes the picture.
// A 10th generation Intel laptop chip takes 11 ms for a 1920x1080 picture, its processor 19 ms.
#pragma once
#include <cstring>
#include <string>
#include "vaapi.h"
#include <va/va_enc_h264.h> // needs va.h, which vaapi.h includes
#include "../windows/software.h"

#define VA(name) reinterpret_cast<decltype(&va##name)>(dlsym(Gpu::library(), "va" #name))
#define CALL(name, ...) check(VA(name)(va, __VA_ARGS__), #name)

struct Vaapi264 final : Gpu, Software {
  unsigned cw, ch;
  VAConfigID config = VA_INVALID_ID;
  VAContextID context = VA_INVALID_ID;
  VASurfaceID surfaces[3]{}; // the last picture, the one being written, the source
  VABufferID coded = VA_INVALID_ID;
  std::vector<VABufferID> buffers;
  unsigned number = 0, keys = 0; // pictures since the last key picture; key pictures
  uint32_t headers = 0;          // that the driver takes from us

  Vaapi264(unsigned width, unsigned height) : Gpu(VAProfileH264High), Software(width, height, true) {
    VAConfigAttrib can{VAConfigAttribEncPackedHeaders, 0};
    CALL(GetConfigAttributes, VAProfileH264High, entry, &can, 1);
    if (can.value != VA_ATTRIB_NOT_SUPPORTED) headers = can.value & (VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_SLICE);
    VAConfigAttrib a[]{{VAConfigAttribRTFormat, VA_RT_FORMAT_YUV420}, {VAConfigAttribRateControl, VA_RC_CQP}, {VAConfigAttribEncPackedHeaders, headers}};
    CALL(CreateConfig, VAProfileH264High, entry, a, headers ? 3 : 2, &config);
    unsigned n = 0;
    CALL(QuerySurfaceAttributes, config, nullptr, &n);
    std::vector<VASurfaceAttrib> all(n);
    CALL(QuerySurfaceAttributes, config, all.data(), &n);
    Range x{w}, y{h};
    x.max = y.max = 4096;
    for (auto &a : all) {
      unsigned v = a.value.value.i;
      if (a.type == VASurfaceAttribMinWidth) x.min = v;
      if (a.type == VASurfaceAttribMaxWidth) x.max = std::min(x.max, v);
      if (a.type == VASurfaceAttribMinHeight) y.min = v;
      if (a.type == VASurfaceAttribMaxHeight) y.max = std::min(y.max, v);
    }
    cw = x.coded(), ch = y.coded();
    VASurfaceAttrib nv12{VASurfaceAttribPixelFormat, VA_SURFACE_ATTRIB_SETTABLE, {VAGenericValueTypeInteger, {VA_FOURCC_NV12}}};
    CALL(CreateSurfaces, VA_RT_FORMAT_YUV420, cw, ch, surfaces, 3, &nv12, 1);
    CALL(CreateContext, config, cw, ch, VA_PROGRESSIVE, surfaces, 3, &context);
    CALL(CreateBuffer, context, VAEncCodedBufferType, cw * ch * 3 / 2 + 65536, 1, nullptr, &coded);
    note("VA-API H.264 %ux%u, %s\n", w, h, VA(QueryVendorString)(va));
    live_encoder((std::string("VA-API H.264 ") + VA(QueryVendorString)(va)).c_str());
  }

  template <class T> void add(VABufferType type, T *data, unsigned bytes = sizeof(T)) {
    buffers.emplace_back();
    CALL(CreateBuffer, context, type, bytes, 1, (void *)data, &buffers.back());
  }
  static Bits nal(uint8_t kind) {
    Bits b;
    b.out = {0, 0, 0, 1}, b.count = 32;
    return b.u(8, kind);
  }
  void packed(unsigned type, Bits &b) {
    if (!(headers & (type == VAEncPackedHeaderSlice ? VA_ENC_PACKED_HEADER_SLICE : VA_ENC_PACKED_HEADER_SEQUENCE))) return;
    unsigned spare = (8 - b.count % 8) % 8;
    b.u(spare, 0);
    VAEncPackedHeaderParameterBuffer p{type, b.count - spare, 1, {}};
    add(VAEncPackedHeaderParameterBufferType, &p);
    add(VAEncPackedHeaderDataBufferType, b.out.data(), b.out.size());
  }
  void parameters() {
    const unsigned across = cw / 16, down = ch / 16, right = (cw - w) / 2, below = (ch - h) / 2;
    VAEncSequenceParameterBufferH264 s{};
    s.level_idc = across * down > 8704 ? 52 : 42;
    s.intra_period = s.intra_idr_period = 1 << 30;
    s.ip_period = 1;
    s.max_num_ref_frames = 1;
    s.picture_width_in_mbs = across, s.picture_height_in_mbs = down;
    s.seq_fields.bits.chroma_format_idc = 1;
    s.seq_fields.bits.frame_mbs_only_flag = s.seq_fields.bits.direct_8x8_inference_flag = 1;
    s.seq_fields.bits.log2_max_frame_num_minus4 = 12;
    s.seq_fields.bits.pic_order_cnt_type = 2;
    s.frame_cropping_flag = right || below;
    s.frame_crop_right_offset = right, s.frame_crop_bottom_offset = below;
    add(VAEncSequenceParameterBufferType, &s);

    Bits b = nal(0x67);
    b.u(8, 100).u(8, 0).u(8, s.level_idc).ue(0).ue(1).ue(0).ue(0).u(2, 0);
    b.ue(12).ue(2).ue(1).u(1, 0).ue(across - 1).ue(down - 1).u(2, 3);
    b.u(1, s.frame_cropping_flag);
    if (s.frame_cropping_flag) b.ue(0).ue(right).ue(0).ue(below);
    // VUI: BT.709, limited range, and no picture waits for a later one.
    b.u(1, 1).u(2, 0).u(1, 1).u(3, 5).u(1, 0).u(1, 1).u(24, 0x010101).u(5, 0);
    b.u(2, 3).ue(0).ue(0).ue(15).ue(15).ue(0).ue(1).end();
    // PPS: CABAC, 8x8 transforms.
    Bits p = nal(0x68);
    p.ue(0).ue(0).u(2, 2).ue(0).ue(0).ue(0).u(3, 0).se(0).se(0).se(0).u(3, 4).u(2, 2).se(0).end();
    b.out.insert(b.out.end(), p.out.begin(), p.out.end()), b.count += p.count;
    packed(VAEncPackedHeaderSequence, b);
  }
  void upload() {
    VAImage image;
    uint8_t *p;
    CALL(DeriveImage, surfaces[2], &image);
    CALL(MapBuffer, image.buf, (void **)&p);
    auto from = planes.data();
    for (unsigned y = 0; y < ch; ++y) { // repeating the edge out to whole blocks
      auto to = p + image.offsets[0] + y * image.pitches[0];
      auto row = from + size_t(std::min(y, h - 1)) * w;
      memcpy(to, row, w), memset(to + w, row[w - 1], cw - w);
    }
    for (unsigned y = 0; y < ch / 2; ++y) {
      auto to = p + image.offsets[1] + y * image.pitches[1];
      auto row = from + size_t(h + std::min(y, h / 2 - 1)) * w;
      memcpy(to, row, w);
      for (unsigned x = w; x < cw; ++x) to[x] = to[x - 2];
    }
    CALL(UnmapBuffer, image.buf);
    CALL(DestroyImage, image.image_id);
  }

  size_t picture(bool key, int qp, uint64_t, uint8_t *dst, size_t cap) override {
    upload();
    if (key) number = 0, ++keys, parameters();
    const VAPictureH264 none{VA_INVALID_ID, 0, VA_PICTURE_H264_INVALID, 0, 0, {}};
    const int order = 2 * number;
    VAEncPictureParameterBufferH264 p{};
    p.CurrPic = {surfaces[1], number & 0xffff, 0, order, order, {}};
    std::fill_n(p.ReferenceFrames, 16, none);
    if (!key) p.ReferenceFrames[0] = {surfaces[0], (number - 1) & 0xffff, VA_PICTURE_H264_SHORT_TERM_REFERENCE, order - 2, order - 2, {}};
    p.coded_buf = coded;
    p.frame_num = number & 0xffff;
    p.pic_init_qp = 26;
    p.pic_fields.bits.idr_pic_flag = key;
    p.pic_fields.bits.reference_pic_flag = 1;
    p.pic_fields.bits.entropy_coding_mode_flag = 1;
    p.pic_fields.bits.transform_8x8_mode_flag = 1;
    p.pic_fields.bits.deblocking_filter_control_present_flag = 1;
    add(VAEncPictureParameterBufferType, &p);
    struct { VAEncMiscParameterType type; VAEncMiscParameterBufferQualityLevel fastest; } speed{VAEncMiscParameterTypeQualityLevel, {7, {}}};
    if (key) add(VAEncMiscParameterBufferType, &speed);

    VAEncSliceParameterBufferH264 l{};
    l.num_macroblocks = cw / 16 * (ch / 16);
    l.macroblock_info = VA_INVALID_ID;
    l.slice_type = key ? 2 : 0;
    l.idr_pic_id = keys & 1;
    l.slice_qp_delta = qp - 26;
    std::fill_n(l.RefPicList0, 32, none);
    std::fill_n(l.RefPicList1, 32, none);
    l.RefPicList0[0] = p.ReferenceFrames[0];
    Bits b = nal(key ? 0x65 : 0x61);
    b.ue(0).ue(key ? 7 : 5).ue(0).u(16, p.frame_num);
    if (key) b.ue(l.idr_pic_id).u(2, 0);
    else b.u(3, 0).ue(0); // one reference in its usual place, kept as usual
    b.se(l.slice_qp_delta).ue(0).se(0).se(0);
    packed(VAEncPackedHeaderSlice, b);
    add(VAEncSliceParameterBufferType, &l);

    CALL(BeginPicture, context, surfaces[2]);
    CALL(RenderPicture, context, buffers.data(), buffers.size());
    CALL(EndPicture, context);
    for (auto id : buffers) VA(DestroyBuffer)(va, id);
    buffers.clear();
    CALL(SyncSurface, surfaces[2]);
    VACodedBufferSegment *part;
    CALL(MapBuffer, coded, (void **)&part);
    bool broken = part->status & VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK;
    size_t n = 0;
    for (; part; n += part->size, part = static_cast<VACodedBufferSegment *>(part->next))
      if (n + part->size <= cap) memcpy(dst + n, part->buf, part->size);
    CALL(UnmapBuffer, coded);
    if (broken || !n || n > cap) throw std::runtime_error("VA-API H.264 picture of " + std::to_string(n) + " bytes");
    ++number;
    std::swap(surfaces[0], surfaces[1]);
    return n;
  }
};
#undef CALL
#undef VA
