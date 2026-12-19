#pragma once
#include "topology.h"

namespace ccd {
// A second process may keep a display of the shared driver alive. Publish
// just our successful add replies to the guard, including both targets
// during a handover. The durable journal remains independent of LUIDs.
struct Slot {
  GUID guid;
  LUID adapter;
  UINT target;
  LONG active;
  void publish(GUID g, LUID a, UINT id) {
    guid = g;
    adapter = a;
    target = id;
    InterlockedExchange(&active, 1);
  }
  void clear() { InterlockedExchange(&active, 0); }
  bool present(const Config &c, const Config &saved) const {
    if (!active)
      return false;
    for (size_t i = 0; i < c.paths.size(); ++i) {
      auto &t = c.paths[i].targetInfo;
      if (t.id == target && t.adapterId.HighPart == adapter.HighPart &&
          t.adapterId.LowPart == adapter.LowPart && !saved.containsTarget(c.names[i]))
        return true;
    }
    return false;
  }
};
struct Watch {
  Handle mapping;
  Slot *slots;
  Watch(Name key, bool create)
      : mapping(create ? CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0,
                                            2 * sizeof(Slot), (key + L"Targets").c_str())
                       : OpenFileMappingW(FILE_MAP_READ, FALSE, (key + L"Targets").c_str())) {
    require(!create || GetLastError() != ERROR_ALREADY_EXISTS, "Stale guard mapping");
    slots = static_cast<Slot *>(MapViewOfFile(
        mapping.value, create ? FILE_MAP_WRITE : FILE_MAP_READ, 0, 0, 2 * sizeof(Slot)));
    require(slots, "Cannot map guard targets");
  }
  // Release the leases only once the physical primary is back.
  void restorePrimary(const Config &saved) {
    auto c = query();
    if (c.contains(saved)) {
      if (c.primary() != c.index(saved.names[saved.primary()]))
        promote(saved.names[saved.primary()]);
      return;
    }
    for (size_t i = 0; i < c.names.size(); ++i)
      require(saved.containsTarget(c.names[i]) || slots[0].present(c.single(i), saved) ||
                  slots[1].present(c.single(i), saved), "Unknown target");
    submit(reactivated(saved, query(QDC_ALL_PATHS)), true);
  }
  ~Watch() { UnmapViewOfFile(slots); }
};
} // namespace ccd
