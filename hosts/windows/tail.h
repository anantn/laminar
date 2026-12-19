#pragma once
#include <cstdint>

// One verification per burst. Cursor-only motion and drag keepalives do
// not change WGC pixels. Never turn an idle desktop into a periodic poll.
struct CaptureTail {
  uint64_t due = 0, cooldown = 0;
  void input(int kind, uint64_t now, bool stroke = false) {
    // Continuous held motion must not keep postponing the check.
    if (stroke && !due)
      due = now + 50000000;
    if (kind != 1 && kind != 8)
      due = now + 50000000;
  }
  void captured(uint64_t stamp) {
    // Leave time for the destination thread and DWM to finish painting.
    if (due && stamp + 15000000 >= due)
      due = 0;
  }
  bool verify(uint64_t now) {
    if (!due || now < due || now < cooldown)
      return false;
    due = 0;
    cooldown = now + 250000000;
    return true;
  }
};
