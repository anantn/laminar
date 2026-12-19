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
struct Target {
  LUID adapter;
  UINT id;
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

inline bool equalLuid(const LUID &a, const LUID &b) {
  return a.LowPart == b.LowPart && a.HighPart == b.HighPart;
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

class Lease final : public VirtualDisplay {
  HANDLE device = INVALID_HANDLE_VALUE;
  GUID guid{};
  Target target{};
  ccd::Slot *slot = nullptr;
  bool attached = false;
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
  HMONITOR attach(unsigned w, unsigned h, unsigned hz) override {
    if (attached || (IsEqualGUID(guid, GUID{}) && FAILED(CoCreateGuid(&guid))))
      throw std::runtime_error("Display GUID");
    Add request{api, leaseId(guid), displayId(guid), w, h, 0, 0, hz * 1000, timeout, "Laminar", 0, 0};
    Added added{};
    if (!call(code(1, FILE_READ_ACCESS | FILE_WRITE_ACCESS), &request, sizeof(request), &added,
              sizeof(added)))
      fail("add");
    target = {added.adapter, added.target};
    attached = true;
    if (slot)
      slot->publish(guid, target.adapter, target.id);
    note("Virtual display %ux%u@%u, target %lx:%lx/%u\n", w, h, hz, target.adapter.HighPart,
         target.adapter.LowPart, target.id);
    ping = std::jthread([this](std::stop_token stop) {
      while (!stop.stop_requested()) {
        Keep k{api, leaseId(guid), timeout, 0};
        // Version 3.8 answers with nothing at all, so nothing is asked for.
        if (!call(code(3, FILE_READ_ACCESS | FILE_WRITE_ACCESS), &k, sizeof(k))) {
          lost = true;
          break;
        }
        if (WaitForSingleObject(stopPing.value, 250) != WAIT_TIMEOUT)
          break;
      }
    });
    for (int i = 0; i < 100; ++i) {
      check();
      if (auto monitor = resolve(target, w, h, hz))
        return monitor;
      Sleep(50);
    }
    throw std::runtime_error("Extended display did not reach requested mode");
  }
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
