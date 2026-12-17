#pragma once
#include <algorithm>
#include "Live.h"

// Hosts: what a viewer without the fuller message can still do is one strength.
// False if the whole message did not go.
template <class Full, class Plain> bool deliver(Feel f, Full full, Plain plain) {
  if (full(f) > 0) return true;
  if (f.kind == 1) plain(f.index, *std::max_element(f.data, f.data + 4), f.data[4]);
  // A Steam Controller's rumble: the two motors' 16-bit speeds at 4 and 7.
  if (f.kind == 2 && f.length >= 9 && f.data[0] == 0x80) plain(f.index, std::max(f.data[5], f.data[8]), 100);
  return false;
}
inline bool deliver(Live *live, Feel f) {
  return deliver(f, [&](Feel &f) { return live_feel(live, &f); },
          [&](uint8_t i, uint8_t strength, uint8_t ms) { live_rumble(live, i, strength, ms); });
}
