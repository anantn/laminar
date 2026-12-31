// The screen's pictures and the pointer as the portal gives them, through PipeWire.
#pragma once
#include "pages.h"
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>

struct Flow : Pages {
  static constexpr unsigned pointer = SPRITE_SOURCE; // the largest that is taken, in dots each way. GNOME offers 384 and nothing else
  pw_thread_loop *loop = nullptr;
  pw_context *context = nullptr;
  pw_core *core = nullptr;
  pw_stream *stream = nullptr;
  spa_hook hook{};
  spa_video_info_raw format{};
  std::array<uint32_t *, 4> memory{};
  bool turned = false, going = false, bad = false;
  // The pointer, for the host's own thread. Held by `mutex`.
  struct Pointer {
    bool here = false, fresh = false;
    int x = 0, y = 0, hotX = 0, hotY = 0;
    unsigned w = 0, h = 0;
    std::vector<uint32_t> bgra;
  } arrow;

  ~Flow() {
    leave();
    drop();
    for (auto p : memory) ::free(p);
  }
  void leave() {
    if (loop) pw_thread_loop_stop(loop);
    going = false;
    if (stream) pw_stream_destroy(std::exchange(stream, nullptr));
    if (core) pw_core_disconnect(std::exchange(core, nullptr));
    if (context) pw_context_destroy(std::exchange(context, nullptr));
    if (loop) pw_thread_loop_destroy(std::exchange(loop, nullptr));
    bad = false, format = {};
  }
  // Connects, directly without an `fd`, and waits for the size.
  bool open(int fd, uint32_t node, unsigned most, unsigned &w, unsigned &h) {
    static bool once = (pw_init(nullptr, nullptr), true);
    (void)once;
    leave();
    loop = pw_thread_loop_new("laminar-capture", nullptr);
    if (loop) context = pw_context_new(pw_thread_loop_get_loop(loop), nullptr, 0);
    if (!context || pw_thread_loop_start(loop) < 0) return fd >= 0 && close(fd), false;
    pw_thread_loop_lock(loop);
    core = fd < 0 ? pw_context_connect(context, nullptr, 0) : pw_context_connect_fd(context, fd, nullptr, 0); // which closes it
    if (core) stream = pw_stream_new(core, "Laminar", pw_properties_new(PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_MEDIA_ROLE, "Screen",
        PW_KEY_NODE_DONT_RECONNECT, "true", "node.dont-fallback", "true", nullptr)); // this screen or nothing, never a camera
    bool ok = stream;
    if (ok) {
      static const pw_stream_events events = [] {
        pw_stream_events e{};
        e.version = PW_VERSION_STREAM_EVENTS;
        e.state_changed = [](void *p, pw_stream_state, pw_stream_state now, const char *why) {
          auto &me = *static_cast<Flow *>(p);
          if (now == PW_STREAM_STATE_ERROR || (now == PW_STREAM_STATE_UNCONNECTED && me.going)) {
            if (why) fprintf(stderr, "PipeWire: %s\n", why);
            me.bad = true;
            if (me.going) me.fail("The desktop ended the capture");
          }
          pw_thread_loop_signal(me.loop, false);
        };
        e.param_changed = [](void *p, uint32_t id, const spa_pod *param) { if (id == SPA_PARAM_Format && param) static_cast<Flow *>(p)->agreed(param); };
        e.process = [](void *p) { static_cast<Flow *>(p)->process(); };
        return e;
      }();
      pw_stream_add_listener(stream, &hook, &events, this);
      uint8_t room[1024];
      spa_pod_builder b = SPA_POD_BUILDER_INIT(room, sizeof room);
      auto usual = SPA_RECTANGLE(w, h);
      auto any = SPA_FRACTION(0, 1), slow = SPA_FRACTION(1, 1), fast = SPA_FRACTION(most, 1);
      const spa_pod *params[] = {static_cast<spa_pod *>(spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
          SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video), SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
          SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA),
          SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(&usual, &usual, &usual),
          SPA_FORMAT_VIDEO_framerate, SPA_POD_Fraction(&any),
          SPA_FORMAT_VIDEO_maxFramerate, SPA_POD_CHOICE_RANGE_Fraction(&fast, &slow, &fast)))};
      ok = pw_stream_connect(stream, PW_DIRECTION_INPUT, node, pw_stream_flags(PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS), params, 1) >= 0;
      for (int i = 0; ok && !format.size.width && !bad && i < 10; ++i) pw_thread_loop_timed_wait(loop, 1);
    }
    ok = ok && format.size.width && !bad;
    if (ok) w = format.size.width, h = format.size.height;
    pw_thread_loop_unlock(loop);
    if (!ok) fprintf(stderr, "The desktop's pictures don't come through PipeWire\n");
    return ok;
  }
  bool prepare() {
    unsigned w = format.size.width, h = format.size.height;
    pw_thread_loop_lock(loop);
    bool all = true;
    for (int i = 0; i < 4 && all; ++i) {
      memory[i] = static_cast<uint32_t *>(aligned_alloc(4096, (size_t(w) * h * 4 + 4095) & ~size_t(4095)));
      if ((all = memory[i])) adopt(i, memory[i], w, h);
    }
    pw_thread_loop_unlock(loop);
    if (!all) return fprintf(stderr, "No memory for the screen's pictures\n"), false;
    note("Screen %ux%u through PipeWire, pinned %d\n", w, h, int(slots[0].pinned));
    return true;
  }
  void start() {
    pw_thread_loop_lock(loop);
    going = true;
    pw_thread_loop_unlock(loop);
    // Whatever came until now was thrown away: have the desktop send the screen again.
    pw_thread_loop_lock(loop);
    pw_stream_set_active(stream, false);
    pw_stream_set_active(stream, true);
    pw_thread_loop_unlock(loop);
  }

private:
  void agreed(const spa_pod *param) {
    spa_video_info_raw next{};
    if (spa_format_video_raw_parse(param, &next) < 0) return;
    if (going && (next.size.width != format.size.width || next.size.height != format.size.height)) return fail("The screen changed its size");
    format = next;
    turned = format.format == SPA_VIDEO_FORMAT_RGBx || format.format == SPA_VIDEO_FORMAT_RGBA;
    uint8_t room[1024];
    spa_pod_builder b = SPA_POD_BUILDER_INIT(room, sizeof room);
    auto cursor = [](unsigned n) { return int(sizeof(spa_meta_cursor) + sizeof(spa_meta_bitmap) + n * n * 4); };
    const spa_pod *params[] = {
        static_cast<spa_pod *>(spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamBuffers, SPA_PARAM_Buffers,
            SPA_PARAM_BUFFERS_buffers, SPA_POD_CHOICE_RANGE_Int(4, 2, 8),
            SPA_PARAM_BUFFERS_dataType, SPA_POD_CHOICE_FLAGS_Int((1 << SPA_DATA_MemFd) | (1 << SPA_DATA_MemPtr)))),
        static_cast<spa_pod *>(spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
            SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header), SPA_PARAM_META_size, SPA_POD_Int(sizeof(spa_meta_header)))),
        static_cast<spa_pod *>(spa_pod_builder_add_object(&b, SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
            SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Cursor), SPA_PARAM_META_size, SPA_POD_CHOICE_RANGE_Int(cursor(64), cursor(1), cursor(pointer))))};
    pw_stream_update_params(stream, params, 3);
    pw_thread_loop_signal(loop, false);
  }
  void process() {
    pw_buffer *newest = nullptr;
    for (pw_buffer *b; (b = pw_stream_dequeue_buffer(stream));) {
      look(b->buffer);
      auto &d = b->buffer->datas[0];
      if (!d.data || !d.chunk->size || d.chunk->flags & SPA_CHUNK_FLAG_CORRUPTED) { // only the pointer moved
        pw_stream_queue_buffer(stream, b);
        continue;
      }
      if (newest) pw_stream_queue_buffer(stream, newest);
      newest = b;
    }
    if (!newest) return;
    if (going) {
      auto &d = newest->buffer->datas[0];
      auto head = static_cast<spa_meta_header *>(spa_buffer_find_meta_data(newest->buffer, SPA_META_Header, sizeof(spa_meta_header)));
      unsigned w = format.size.width, h = format.size.height;
      auto from = static_cast<const char *>(d.data) + d.chunk->offset;
      size_t each = d.chunk->stride > 0 ? d.chunk->stride : size_t(w) * 4;
      if (d.chunk->offset + each * (h - 1) + size_t(w) * 4 <= d.maxsize) {
        for (unsigned y = 0; y < h; ++y) memcpy(back->pixels() + size_t(y) * w, from + y * each, size_t(w) * 4);
        if (turned) swap(back->pixels(), size_t(w) * h);
        publish(head && head->pts > 0 ? head->pts : 0);
      }
    }
    pw_stream_queue_buffer(stream, newest);
  }
  void look(spa_buffer *b) {
    auto c = static_cast<spa_meta_cursor *>(spa_buffer_find_meta_data(b, SPA_META_Cursor, sizeof(spa_meta_cursor)));
    if (!c) return;
    std::lock_guard lock(mutex);
    if (!spa_meta_cursor_is_valid(c)) {
      if (arrow.here) arrow.here = false, arrow.fresh = true;
      return;
    }
    if (!arrow.here) arrow.here = arrow.fresh = true;
    arrow.x = c->position.x, arrow.y = c->position.y;
    if (c->bitmap_offset < sizeof(spa_meta_cursor)) return; // the same picture
    auto bits = SPA_PTROFF(c, c->bitmap_offset, spa_meta_bitmap);
    unsigned w = bits->size.width, h = bits->size.height;
    if (w > pointer || h > pointer) return;
    if (bits->offset < sizeof(spa_meta_bitmap)) w = h = 0; // hidden
    arrow.hotX = c->hotspot.x, arrow.hotY = c->hotspot.y, arrow.w = w, arrow.h = h, arrow.fresh = true;
    arrow.bgra.resize(size_t(w) * h);
    for (unsigned y = 0; y < h; ++y) memcpy(arrow.bgra.data() + size_t(y) * w, SPA_PTROFF(bits, bits->offset + size_t(y) * bits->stride, void), size_t(w) * 4);
    if (bits->format == SPA_VIDEO_FORMAT_RGBA) swap(arrow.bgra.data(), arrow.bgra.size());
  }
};
