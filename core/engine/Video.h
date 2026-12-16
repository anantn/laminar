#pragma once
#include "../live/include/Live.h"
#include <time.h>

static inline void note_coded(uint32_t *done) { __atomic_store_n(done, 1, __ATOMIC_RELEASE); }

/// Waits for `note_coded` without sleeping, `most` nanoseconds at the longest.
/// macOS slows the memory down when the processor looks idle, and a picture
/// then takes the encoder twice as long: 41 ms instead of 18 at 3456x2168 on an
/// M4 Max. A core that waits in `wfe` counts as busy, wakes about every
/// microsecond and draws next to nothing. Waiting only part of the time, a
/// real-time thread and the encoder's own settings all left it slow.
static inline void await_coded(const uint32_t *done, uint64_t most) {
  const uint64_t end = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + most;
  while (!__atomic_load_n(done, __ATOMIC_ACQUIRE) && clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < end) {
#if defined(__arm64__)
    __asm__ volatile("wfe");
#else
    __asm__ volatile("pause");
#endif
  }
}
