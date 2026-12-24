// Pictures of a monitor, or of the pointer, that the desktop copies into memory shared
// with it (ext-image-copy-capture-v1). It answers once there is something new, so nobody
// has to keep looking.
#pragma once
#include "desk.h"
#include <sys/mman.h>
#include <unistd.h>

// Memory that both can see. It begins at a page.
struct Shared {
  wl_buffer *buffer = nullptr;
  uint32_t *data = nullptr;
  size_t bytes = 0;
  bool make(wl_shm *shm, unsigned w, unsigned h, uint32_t format) {
    free();
    int fd = memfd_create("laminar", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (fd < 0) return false;
    size_t size = size_t(w) * h * 4;
    if (!ftruncate(fd, size)) {
      fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK);
      auto p = mmap(nullptr, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
      if (p != MAP_FAILED) {
        data = static_cast<uint32_t *>(p), bytes = size;
        auto pool = wl_shm_create_pool(shm, fd, size);
        buffer = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4, format);
        wl_shm_pool_destroy(pool);
      }
    }
    close(fd);
    return buffer;
  }
  void free() {
    if (buffer) wl_buffer_destroy(buffer);
    if (data) munmap(data, bytes);
    buffer = nullptr, data = nullptr;
  }
  ~Shared() { free(); }
};

struct Shots {
  ext_image_copy_capture_session_v1 *session = nullptr;
  ext_image_copy_capture_frame_v1 *frame = nullptr;
  unsigned w = 0, h = 0;          // as the desktop wants it now
  std::vector<uint32_t> formats;  // of wl_shm
  bool settled = false;           // it has said all of that
  bool over = false;              // there won't be more
  unsigned changes = 0;           // times it said so
  enum Now { Idle, Waiting, Ready, Failed } now = Idle;
  bool misfit = false;            // failed because the size or format changed
  uint64_t shown = 0;             // when the desktop put it on the monitor, on the monotonic clock

  void open(ext_image_copy_capture_session_v1 *it) {
    session = it;
    static const ext_image_copy_capture_session_v1_listener listen{
        [](void *s, auto *, uint32_t w, uint32_t h) { me(s).fresh(), me(s).w = w, me(s).h = h; },
        [](void *s, auto *, uint32_t format) { me(s).fresh(), me(s).formats.push_back(format); },
        [](void *s, auto *, wl_array *) { me(s).fresh(); },
        [](void *s, auto *, uint32_t, wl_array *) { me(s).fresh(); },
        [](void *s, auto *) { me(s).settled = true, ++me(s).changes; },
        [](void *s, auto *) { me(s).over = true; }};
    ext_image_copy_capture_session_v1_add_listener(session, &listen, this);
  }
  bool has(uint32_t format) const {
    for (auto f : formats)
      if (f == format) return true;
    return false;
  }
  // The next picture that differs, into this memory. turn() the desk until it is Ready or Failed.
  void ask(const Shared &to, unsigned width, unsigned height) {
    end();
    frame = ext_image_copy_capture_session_v1_create_frame(session);
    static const ext_image_copy_capture_frame_v1_listener listen{
        [](void *, auto *, uint32_t) {},
        [](void *, auto *, int32_t, int32_t, int32_t, int32_t) {},
        [](void *s, auto *, uint32_t high, uint32_t low, uint32_t ns) { me(s).shown = ((uint64_t(high) << 32) + low) * 1'000'000'000 + ns; },
        [](void *s, auto *) { me(s).now = Ready; },
        [](void *s, auto *, uint32_t why) {
          me(s).now = Failed, me(s).misfit = why == EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_BUFFER_CONSTRAINTS;
          if (why == EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_STOPPED) me(s).over = true;
        }};
    ext_image_copy_capture_frame_v1_add_listener(frame, &listen, this);
    ext_image_copy_capture_frame_v1_attach_buffer(frame, to.buffer);
    ext_image_copy_capture_frame_v1_damage_buffer(frame, 0, 0, width, height);
    ext_image_copy_capture_frame_v1_capture(frame);
    now = Waiting, misfit = false, shown = 0;
  }
  void end() {
    if (frame) ext_image_copy_capture_frame_v1_destroy(frame);
    frame = nullptr, now = Idle;
  }
  ~Shots() {
    end();
    if (session) ext_image_copy_capture_session_v1_destroy(session);
  }

private:
  static Shots &me(void *s) { return *static_cast<Shots *>(s); }
  void fresh() { // the first word after the last "done"
    if (settled) settled = false, formats.clear();
  }
};
