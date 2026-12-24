// The X11 host's slots, comparison, mailbox and encoder (../capture.h) for pictures that come
// from a Wayland desktop.
#pragma once
#include "../capture.h"

struct Pages : Capture {
  std::array<XImage, 4> images{};
  Slot *back = &slots[2], *last = &slots[0];
  Compare compare;
  unsigned looks = 0;

  // Before the memory of its slots goes: nothing touches them after this.
  void drop() {
    worker = {};
    for (auto &slot : slots) {
      if (slot.pinned) CU(cuMemHostUnregister)(slot.im->data);
      slot.im = nullptr, slot.pinned = false;
    }
  }
  // Memory that starts at a page, for one slot.
  void adopt(int i, uint32_t *data, unsigned w, unsigned h) {
    auto &im = images[i];
    im.width = w, im.height = h, im.bytes_per_line = w * 4, im.bits_per_pixel = 32;
    im.data = reinterpret_cast<char *>(data);
    auto &slot = slots[i];
    slot.im = &im;
    slot.behind.assign(((w + 63) / 64) * ((h + 63) / 64), 1);
    if (cuda) slot.pinned = !CU(cuMemHostRegister_v2)(data, size_t(w) * h * 4, 0);
  }
  static void swap(uint32_t *px, size_t n) { // red and blue
    for (size_t i = 0; i < n; ++i) px[i] = (px[i] & 0xff00ff00) | (px[i] >> 16 & 255) | (px[i] & 255) << 16;
  }
  void fail(const char *why) {
    fprintf(stderr, "%s\n", why);
    std::lock_guard lock(mutex);
    failed = true;
  }
  // The picture in `back` goes to the encoder, unless nothing differs. `shown`: when the
  // desktop drew it, on the monotonic clock, or 0.
  bool publish(uint64_t shown) {
    ++looks;
    auto stamp = live_clock();
    uint64_t mono = std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count(), age = mono - shown;
    back->stamp = stamp;
    Slot *owned;
    {
      std::lock_guard lock(mutex);
      owned = front;
    }
    if (!compare(*back, *last, *owned) && last->stamp) return false;
    std::lock_guard lock(mutex);
    // As in the X11 capture: what differs from the picture that the engine has.
    back->changed = front == owned ? compare.front : compare.last;
    back->since = front->stamp;
    back->drawn = shown && age < 100'000'000 ? stamp - age : 0;
    back->looks = std::exchange(looks, 0);
    last = back;
    std::swap(back, mail);
    fresh = true;
    return true;
  }
};
