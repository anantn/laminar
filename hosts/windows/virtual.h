#pragma once
#include "note.h"
#include "watch.h"
#include <memory>
#include <thread>
#include <objbase.h>
#include <cmath>
#include <cfgmgr32.h>
#include <winioctl.h>
#include <atomic>
#include <stop_token>

// The owner keeps this lease alive until WGC and the player have closed.
// A missing provider is distinct from a failed or denied display request.
struct VirtualDisplay {
  virtual HMONITOR attach(unsigned w, unsigned h, unsigned hz) = 0;
  virtual void check() const = 0;
  virtual ~VirtualDisplay() = default;
};

struct DisplayAwake {
  EXECUTION_STATE previous;
  DisplayAwake() : previous(SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED)) {
    if (!previous)
      throw std::runtime_error("Cannot keep display awake");
    note("Display required\n");
  }
  ~DisplayAwake() {
    if (!SetThreadExecutionState(previous))
      fprintf(stderr, "Failed to restore execution state\n");
  }
};

namespace virtual_display {
// The control interface of libvirtualdisplay 3.6 and later (MIT, by Nonary). A
// display belongs to a lease. The driver takes it away by itself once nobody
// has fed the lease for `timeout`, so a host that dies leaves none behind.
constexpr GUID interfaceId{
    0x5f894d6c, 0x3a69, 0x48a2, {0x86, 0xef, 0xe4, 0xc6, 0x71, 0x93, 0x2d, 0x63}};
constexpr GUID api{
    0xa2864284, 0x77fe, 0x4336, {0xa8, 0x28, 0x00, 0xfe, 0xec, 0x89, 0xeb, 0xac}};
constexpr UINT timeout = 3000; // ms, the shortest it takes
struct Version {
  GUID api;
  USHORT major, minor, patch, reserved;
};
struct Add {
  GUID api;
  UINT64 lease, display;
  UINT width, height, widthMm, heightMm, millihertz, timeout;
  char name[32];
  UINT flags, nits;
};
struct Added {
  GUID api;
  UINT64 lease, display;
  LUID adapter;
  UINT target, connector, timeout, reserved;
};
struct Keep {
  GUID api;
  UINT64 lease;
  UINT timeout, reserved;
};
using ccd::equalLuid;
struct Target {
  LUID adapter;
  UINT id;
  size_t find(const ccd::Config &c, size_t i = 0) const {
    for (; i < c.paths.size(); ++i) {
      auto &t = c.paths[i].targetInfo;
      if (t.id == id && equalLuid(t.adapterId, adapter) && !c.names[i].empty()) return i;
    }
    return i;
  }
};
static_assert(sizeof(Version) == 24 && sizeof(Add) == 96 && sizeof(Added) == 56 &&
              sizeof(Keep) == 32);
constexpr DWORD code(DWORD n, DWORD access) {
  return CTL_CODE(FILE_DEVICE_UNKNOWN, 0x900 + n, METHOD_BUFFERED, access);
}
// Windows remembers a display's settings by its id: the same viewer, the same id.
inline UINT64 displayId(const GUID &g) {
  UINT64 n;
  memcpy(&n, &g, 8);
  return n ? n : 1;
}
inline UINT64 leaseId(const GUID &g) {
  UINT64 n;
  memcpy(&n, g.Data4, 8);
  return n | 0x6000000000000000ull; // lower ones are the driver's own
}

inline void fail(const char *op, DWORD error = GetLastError()) {
  fprintf(stderr, "Virtual display %s failed (%lu)\n", op, error);
  throw std::runtime_error(op);
}

inline HMONITOR resolve(Target target, unsigned w, unsigned h, unsigned hz, bool quiet = false) {
  UINT n, m;
  if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &n, &m))
    return nullptr;
  std::vector<DISPLAYCONFIG_PATH_INFO> paths(n);
  std::vector<DISPLAYCONFIG_MODE_INFO> modes(m);
  if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &n, paths.data(), &m, modes.data(), nullptr))
    return nullptr;
  paths.resize(n);
  for (const auto &path : paths) {
    const auto &t = path.targetInfo;
    const auto &s = path.sourceInfo;
    if (t.id != target.id || !equalLuid(t.adapterId, target.adapter))
      continue;
    if (std::count_if(paths.begin(), paths.end(), [&](const auto &other) {
          return s.id == other.sourceInfo.id && equalLuid(s.adapterId, other.sourceInfo.adapterId);
        }) != 1)
      throw std::runtime_error("Refusing cloned target");
    DISPLAYCONFIG_SOURCE_DEVICE_NAME source{};
    source.header = {DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, sizeof(source), s.adapterId, s.id};
    if (DisplayConfigGetDeviceInfo(&source.header) || s.modeInfoIdx >= m)
      return nullptr;
    const auto &mode = modes[s.modeInfoIdx].sourceMode;
    auto monitor = MonitorFromPoint({mode.position.x, mode.position.y}, MONITOR_DEFAULTTONULL);
    MONITORINFOEXW info{};
    info.cbSize = sizeof(info);
    if (!monitor || !GetMonitorInfoW(monitor, &info) ||
        wcscmp(info.szDevice, source.viewGdiDeviceName))
      return nullptr;

    const auto &rate = t.refreshRate;
    if (!rate.Denominator || mode.width != w || mode.height != h ||
        std::abs(double(rate.Numerator) / rate.Denominator - hz) > 0.25)
      return nullptr;
    if (!quiet)
      note("Virtual display %ls at %ld,%ld %ux%u %u/%u Hz\n", info.szDevice, mode.position.x,
            mode.position.y, w, h, rate.Numerator, rate.Denominator);
    return monitor;
  }
  return nullptr;
}

struct Projection {
  Target target;
  UINT w, h, hz;
  bool beside; // the monitors, not alone
  LONG result = -1, requests = 0;
  bool listed = true;
  void log(const char *when, const ccd::Config &c = ccd::query()) const {
    auto i = target.find(c);
    if (i == c.paths.size())
      note("%s: virtual display %s\n", when, listed ? "off" : "not listed by Windows");
    else if (c.duplicated(i))
      note("%s: virtual display duplicated\n", when);
    else {
      auto &s = c.source(i);
      auto r = c.paths[i].targetInfo.refreshRate;
      bool onlyRate = s.width == w && s.height == h && (!beside || c.paths.size() > 1) &&
                      (!r.Denominator || std::abs(double(r.Numerator) / r.Denominator - hz) > 0.25);
      note("%s: virtual display %s at %ux%u, %u/%u Hz%s\n", when,
           c.paths.size() == 1 ? "the only display on" : "on", s.width, s.height,
           r.Numerator, r.Denominator, onlyRate ? ", only the rate differs" : "");
    }
  }
  // Is a monitor on that was off before, neither one of `before` nor of those that were `on`?
  bool stranger(const ccd::Config &c, const ccd::Config &before, const ccd::Config &on) const {
    auto ours = target.find(c);
    for (size_t i = 0; i < c.names.size(); ++i)
      if (i != ours && !before.containsTarget(c.names[i]) && !on.containsTarget(c.names[i]))
        return true;
    return false;
  }
  void request(const ccd::Config &before, bool primary = false) {
    auto all = ccd::query(QDC_ALL_PATHS);
    bool available = target.find(all) < all.paths.size();
    if (std::exchange(listed, available) && !available) log("Before request");
    if (!listed) return;
    bool alone = primary && !beside;
    auto c = alone ? ccd::reactivated(before, all) : ccd::extended(before, all, target, w, h, hz);
    if (primary && !alone) c.translate(c.paths.size() - 1);
    if (!requests) log("Before request");
    UINT flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG;
    if (!alone && result == ERROR_BAD_CONFIGURATION) flags |= SDC_ALLOW_CHANGES;
    ++requests;
    auto apply = [](ccd::Config &c, UINT flags) {
      return SetDisplayConfig(UINT(c.paths.size()), c.paths.data(), UINT(c.modes.size()), c.modes.data(), flags);
    };
    auto rc = apply(c, flags);
    // Of three that show the same, ours can't leave and be put elsewhere at once. The next request puts it there.
    if (!alone && rc == ERROR_INVALID_PARAMETER) {
      auto others = ccd::reactivated(before, all);
      note("Without the virtual display first, rc=%ld\n", apply(others, SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG));
    }
    if (rc != std::exchange(result, rc)) {
      note("Virtual display request rc=%ld\n", rc);
      log("After request");
    }
  }
};

// Whether a renewal that failed, `since` ms after the last one that worked, means the display is gone.
// The driver no longer knows it, or has taken it away because nothing reached it for that long.
constexpr bool goneAfter(DWORD error, ULONGLONG since) { return error == ERROR_NOT_FOUND || since >= timeout; }

class Lease final : public VirtualDisplay {
  HANDLE device = INVALID_HANDLE_VALUE;
  GUID guid{};
  Target target{};
  ccd::Slot *slot = nullptr;
  bool attached = false, asked = false;
  std::atomic<bool> lost{false};
  ccd::Handle stopPing{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
  std::jthread ping;
  bool call(DWORD control, void *in = nullptr, DWORD len = 0, void *out = nullptr,
            DWORD size = 0) const {
    DWORD bytes = 0;
    if (!DeviceIoControl(device, control, in, len, out, size, &bytes, nullptr)) return false;
    if (bytes == size) return true;
    SetLastError(ERROR_INVALID_DATA); // another version's answer
    return false;
  }

public:
  static std::unique_ptr<Lease> open() {
    GUID id = interfaceId;
    ULONG len = 0;
    auto status = CM_Get_Device_Interface_List_SizeW(&len, &id, nullptr,
                                                     CM_GET_DEVICE_INTERFACE_LIST_PRESENT);
    if (status != CR_SUCCESS)
      fail("interface size", status);
    std::vector<wchar_t> paths(len);
    status = CM_Get_Device_Interface_ListW(&id, nullptr, paths.data(), len,
                                           CM_GET_DEVICE_INTERFACE_LIST_PRESENT);
    if (status != CR_SUCCESS)
      fail("interface list", status);
    if (paths.empty() || !paths[0])
      return {};
    auto lease = std::make_unique<Lease>();
    lease->device =
        CreateFileW(paths.data(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                    nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    // Sharing goes on with the real screen then.
    if (lease->device == INVALID_HANDLE_VALUE) {
      fprintf(stderr, "Virtual display driver can't be opened (%lu)\n", GetLastError());
      return {};
    }
    Version v{};
    if (!lease->call(code(0, FILE_ANY_ACCESS), nullptr, 0, &v, sizeof(v))) {
      fprintf(stderr, "Virtual display driver doesn't say its version (%lu)\n", GetLastError());
      return {};
    }
    if (!IsEqualGUID(v.api, api) || v.major != 3 || v.minor < 6) {
      fprintf(stderr, "Virtual display driver speaks %u.%u, not 3.6\n", v.major, v.minor);
      return {};
    }
    return lease;
  }
  void identity(GUID id, ccd::Slot &record) {
    guid = id;
    slot = &record;
  }
  bool shows(const GUID &id) const { return !lost && IsEqualGUID(id, guid); }
  // Takes the lease's display away now. One that is gone already is fine.
  bool remove(GUID id) const {
    Keep k{api, leaseId(id), 0, 0};
    return call(code(4, FILE_READ_ACCESS | FILE_WRITE_ACCESS), &k, sizeof(k)) ||
           GetLastError() == ERROR_NOT_FOUND;
  }
  ccd::Name name(const ccd::Config &c) const {
    for (size_t i = 0; i < c.paths.size(); ++i) {
      auto &t = c.paths[i].targetInfo;
      if (t.id == target.id && equalLuid(t.adapterId, target.adapter))
        return c.names[i];
    }
    throw std::runtime_error("Lost virtual display target");
  }
  // Asked at every try of a refused capture: no log line, and a moment in which
  // Windows lists its monitors half rebuilt (a cloned target) gives none, so the
  // next try asks again.
  HMONITOR monitorNow(unsigned w, unsigned h, unsigned hz) const {
    try {
      return resolve(target, w, h, hz, true);
    } catch (const std::exception &) {
      return nullptr;
    }
  }
  HMONITOR resolvePrimary(unsigned w, unsigned h, unsigned hz) const {
    for (int i = 0; i < 40; ++i) {
      check();
      auto monitor = resolve(target, w, h, hz);
      MONITORINFO info{};
      info.cbSize = sizeof(info);
      if (monitor && GetMonitorInfoW(monitor, &info) && (info.dwFlags & MONITORINFOF_PRIMARY))
        return monitor;
      Sleep(50);
    }
    throw std::runtime_error("Virtual primary not mapped");
  }
  Target display() const { return target; }
  // Windows remembers another layout for it than the one asked for.
  bool requested() const { return asked; }
  ULONGLONG add(unsigned w, unsigned h, unsigned hz) {
    if (attached || (IsEqualGUID(guid, GUID{}) && FAILED(CoCreateGuid(&guid))))
      throw std::runtime_error("Display GUID");
    Add request{api, leaseId(guid), displayId(guid), w, h, 0, 0, hz * 1000, timeout, "Laminar", 0, 0};
    Added added{};
    if (!call(code(1, FILE_READ_ACCESS | FILE_WRITE_ACCESS), &request, sizeof(request), &added,
              sizeof(added)))
      fail("add");
    auto start = GetTickCount64();
    target = {added.adapter, added.target};
    attached = true;
    if (slot)
      slot->publish(guid, target.adapter, target.id);
    note("Virtual display %ux%u@%u, target %lx:%lx/%u\n", w, h, hz, target.adapter.HighPart,
         target.adapter.LowPart, target.id);
    ping = std::jthread([this](std::stop_token stop) {
      auto last = GetTickCount64(); // the lease runs from here
      ULONGLONG took = 0, longest = 0;
      unsigned failed = 0;
      while (!stop.stop_requested()) {
        Keep k{api, leaseId(guid), timeout, 0};
        // Version 3.8 answers with nothing at all, so nothing is asked for.
        auto began = GetTickCount64();
        if (!call(code(3, FILE_READ_ACCESS | FILE_WRITE_ACCESS), &k, sizeof(k))) {
          auto error = GetLastError();
          ++failed;
          if (!goneAfter(error, GetTickCount64() - last)) {
            if (!(failed & (failed - 1))) // the 1st, 2nd, 4th ...
              note("Virtual display %08lx not renewed (%lu), %u times so far\n", guid.Data1, error, failed);
            if (WaitForSingleObject(stopPing.value, 250) != WAIT_TIMEOUT)
              break;
            continue;
          }
          // Into laminar.log: nobody sees the host's console.
          note("Virtual display %08lx lost (%lu, asked for %llu ms, %llu ms after the last time, "
               "which took %llu ms, before that %llu ms apart at most, failed %u times)\n",
               guid.Data1, error, GetTickCount64() - began, began - last, took, longest, failed);
          lost = true;
          break;
        }
        longest = std::max(longest, began - last);
        last = began;
        took = GetTickCount64() - began;
        if (WaitForSingleObject(stopPing.value, 250) != WAIT_TIMEOUT)
          break;
      }
    });
    return start;
  }
  HMONITOR attach(unsigned w, unsigned h, unsigned hz) override {
    auto original = ccd::query();
    ccd::Config active;
    return attach(w, h, hz, original, true, active);
  }
  // `before`: the PC's monitors, or with Exclusive display and a change of size the display so
  // far, which may be off by now unless `beside`. Windows can duplicate one onto the other, or
  // turn on a monitor that was off. `on`: all that were on until now, also our display so far,
  // or null when others don't matter, as ours is put alone next.
  // `left`: nobody waits for it any more.
  HMONITOR attach(UINT w, UINT h, UINT hz, const ccd::Config &before, bool beside,
                  ccd::Config &active, const ccd::Config *on = nullptr,
                  const std::atomic<bool> &left = false) {
    auto start = add(w, h, hz), next = start + 1500;
    Projection projection{target, w, h, hz, beside};
    // A permission prompt refuses it all, and the viewer is told so once this gives up.
    int moves = 0; // asked only because the monitors aren't as they were
    bool seen = false;
    auto until = [&] { return start + (left || projection.result == ERROR_ACCESS_DENIED ? 5000 : 10000); };
    while (GetTickCount64() < until()) {
      check();
      try {
        if (resolve(target, w, h, hz, true)) {
          active = ccd::query();
          bool right = !beside || (active.contains(before) && !(on && projection.stranger(active, before, *on)));
          for (size_t i = 0; i < before.names.size(); ++i)
            for (size_t j = 0; j < active.names.size(); ++j)
              if (active.containsTarget(before.names[i]) && active.together(active.index(before.names[i]), j))
                right &= before.duplicated(i) && before.containsTarget(active.names[j]);
          // Windows can also remember other places and rates for them (three monitors, 28 Dec 2026).
          // The picture doesn't wait for that longer than for three requests.
          bool moved = right && beside && on && !active.arranged(before);
          auto now = GetTickCount64();
          if (moved && moves < 3 && now < start + 4000 && projection.result != ERROR_ACCESS_DENIED) {
            // All are on, so Windows has answered: no need to wait for it as above.
            if (!std::exchange(seen, true)) next = std::min(next, now + 200);
            if (now >= next) ++moves;
          } else if (right)
            if (auto monitor = resolve(target, w, h, hz)) {
              if (moved) active.log("Monitors not as they were");
              return monitor;
            }
        }
      } catch (const std::exception &) {}
      if (auto now = GetTickCount64(); now >= next && now < until() && projection.requests < 6) {
        next = now + 500;
        ccd::attempt([&] { projection.request(before); });
        asked = projection.requests;
      }
      Sleep(50);
    }
    ccd::attempt([&] {
      auto c = ccd::query();
      c.log("Not as asked for");
      projection.log("Giving up", c);
    });
    throw std::runtime_error("Extended display did not reach requested mode");
  }
  bool gone() const { return lost; }
  void check() const override {
    if (lost)
      throw std::runtime_error("Virtual display lost");
  }
  ~Lease() override {
    if (ping.joinable()) {
      ping.request_stop();
      SetEvent(stopPing.value);
      ping.join();
    }
    if (attached) {
      if (remove(guid)) {
        if (slot)
          slot->clear();
        note("Virtual display removed %08lx\n", guid.Data1);
      } else
        fprintf(stderr, "Virtual display remove error %lu, it goes in 3 s\n", GetLastError());
    }
    if (device != INVALID_HANDLE_VALUE)
      CloseHandle(device);
  }
};
} // namespace virtual_display

inline std::unique_ptr<VirtualDisplay> openVirtualDisplay() { return virtual_display::Lease::open(); }
