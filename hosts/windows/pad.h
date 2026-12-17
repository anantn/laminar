#pragma once
// Virtual Xbox, PlayStation and Steam controllers through the user-mode driver libvirtualgamepad.
// The wire format is protocol 2 of github.com/Nonary/libvirtualgamepad (MIT,
// Copyright (c) 2026 Chase Payne), include/libvirtualgamepad/protocol.h.
#include "note.h"
#include <algorithm>
#include <array>
#include <cfgmgr32.h>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <future>
#include <string>
#include <utility>
#ifndef CTL_CODE // winioctl.h defines its GUIDs again on a second include
#include <winioctl.h>
#endif
#include "Feel.h"

namespace pads {
constexpr GUID interfaceId{
    0x27debbf5, 0x1d1e, 0x4e9c, {0x90, 0x6d, 0xd1, 0x04, 0xb1, 0x41, 0x8b, 0x2b}};
constexpr DWORD code(DWORD n) {
  return CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800 + n, METHOD_BUFFERED, FILE_READ_DATA | FILE_WRITE_DATA);
}
constexpr DWORD query = code(0), create = code(1), submit = code(3), poll = code(4), touch = code(5), motion = code(6);
constexpr uint16_t protocol = 2, xboxSeries = 4, dualShock4 = 5, dualSense = 6, steam = 9;
#pragma pack(push, 1)
template <class T> struct Request {
  uint32_t size = sizeof(T);
  uint16_t version = protocol, reserved = 0;
};
struct Query : Request<Query> {};
struct Info : Request<Info> {
  uint16_t oldest, newest;
  uint32_t profiles, features, slots, counters;
};
struct Create : Request<Create> {
  uint32_t id;
  uint16_t profile, unused = 0;
};
struct State : Request<State> {
  uint32_t id, buttons = 0;
  int16_t lx = 0, ly = 0, rx = 0, ry = 0; // up and right are positive
  uint8_t lt = 0, rt = 0;
  uint16_t unused = 0;
};
struct Touch : Request<Touch> {
  uint32_t id;
  uint8_t finger, event; // 1 down, 2 up, 3 move
  uint16_t x, y, pressure, unused = 0;
};
struct Motion : Request<Motion> {
  uint32_t id;
  uint8_t kind, unused[3] = {}; // 1 accelerometer, 2 gyroscope
  int32_t axes[3];              // mm/s2 or millidegrees/s
};
struct Poll : Request<Poll> {
  uint32_t id;
};
struct Feedback : Request<Feedback> {
  uint32_t id;
  uint16_t type, length;
  union {
    uint16_t motors[4]; // low, high, then the triggers' on an Xbox pad
    struct {
      uint16_t motors[2];
      uint8_t light[3], valid, players, mute, triggers[22];
    } play;
    struct {
      uint8_t length, unused[3], report[12];
    } steam;
    uint8_t raw[32];
  };
};
#pragma pack(pop)
static_assert(sizeof(Query) == 8 && sizeof(Info) == 28 && sizeof(Create) == 16 && sizeof(State) == 28 &&
              sizeof(Touch) == 22 && sizeof(Motion) == 28 &&
              sizeof(Poll) == 12 && sizeof(Feedback) == 48);

// The driver removes a handle's pads when it closes, also if this host dies.
struct Handle {
  HANDLE h = INVALID_HANDLE_VALUE;
  uint32_t id = 0, profiles = 0;
  uint16_t profile = 0;
  uint8_t kind = 0; // the viewer's, also when it became an Xbox pad here
  Handle() = default;
  Handle(Handle &&o) noexcept
      : h(std::exchange(o.h, INVALID_HANDLE_VALUE)), id(o.id), profiles(o.profiles), profile(o.profile), kind(o.kind) {}
  Handle &operator=(Handle &&o) noexcept {
    std::swap(h, o.h);
    id = o.id, profiles = o.profiles, profile = o.profile, kind = o.kind;
    return *this;
  }
  ~Handle() {
    if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
  }
  explicit operator bool() const { return h != INVALID_HANDLE_VALUE; }
  template <class In, class Out = Query> DWORD call(DWORD op, In in, Out *out = nullptr) {
    DWORD n = 0, want = out ? sizeof(Out) : 0;
    if (!DeviceIoControl(h, op, &in, sizeof in, out, want, &n, nullptr)) return GetLastError();
    return n == want ? ERROR_SUCCESS : ERROR_INVALID_DATA;
  }
};

// Opens the driver, or nothing if it is missing or speaks another protocol.
inline Handle connect(const char **why = nullptr) {
  auto no = [&](const char *reason) {
    if (why) *why = reason;
    return Handle{};
  };
  GUID guid = interfaceId;
  ULONG n = 0;
  if (CM_Get_Device_Interface_List_SizeW(&n, &guid, nullptr, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) || n < 2)
    return no("no virtual controller driver");
  std::wstring paths(n, 0);
  if (CM_Get_Device_Interface_ListW(&guid, nullptr, paths.data(), n, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) ||
      !paths[0])
    return no("no virtual controller driver");
  Handle d;
  d.h = CreateFileW(paths.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION | SECURITY_CONTEXT_TRACKING, nullptr);
  if (!d) return no("the virtual controller driver did not open");
  Info info{};
  if (d.call(query, Query{}, &info) || info.version != protocol) return no("the virtual controller driver has another version");
  if (!(info.profiles >> (xboxSeries - 1) & 1)) return no("the virtual controller driver has no Xbox pad");
  d.profiles = info.profiles;
  return d;
}

// Takes a moment while Windows adds the device, so never on the session's
// thread. Other programs share the driver's 16 places: use the first free one.
inline Handle plug(uint8_t kind) {
  const char *why = "no free place";
  auto d = connect(&why);
  static constexpr uint16_t like[] = {xboxSeries, xboxSeries, dualSense, steam, dualShock4};
  d.kind = kind;
  d.profile = kind < std::size(like) ? like[kind] : xboxSeries;
  if (!(d.profiles >> (d.profile - 1) & 1)) d.profile = xboxSeries;
  for (; d && d.id < 16; ++d.id) {
    Create c{};
    c.id = d.id, c.profile = d.profile;
    auto error = d.call(create, c);
    if (!error) return d;
    if (error != ERROR_BUSY) {
      fprintf(stderr, "Virtual controller failed (%lu)\n", error);
      return {};
    }
  }
  fprintf(stderr, "Virtual controller: %s\n", why);
  return {};
}

struct Pads {
  using Clock = std::chrono::steady_clock;
  struct Slot {
    Handle device;
    std::future<Handle> opening;
    Pad latest{};
    Clock::time_point until{}, retry{}, polled{}, sent{};
    bool touched[2]{};
    std::array<uint8_t, 4> level{}, told{};
    bool playing() const { return level != std::array<uint8_t, 4>{}; }
  };
  std::array<Slot, 4> slots;

  // No caps: the controller left the viewer. A copy left behind would make the
  // same controller, now on this computer, player 2. Older viewers also send no
  // caps while their menu is open, so give those a minute.
  static constexpr std::chrono::seconds gone{10}, left{3}, menu{60};
  void sample(Pad p, Clock::time_point now = Clock::now()) {
    auto &s = slots[p.index & 3];
    if (p.caps) s.until = now + gone;
    else s.until = s.latest.caps & 8 ? now + left : s.latest.caps ? now + menu : s.until;
    s.latest = p;
    if (s.device && p.caps && p.kind != s.device.kind) drop(s); // another controller in its place
    if (s.device) return state(s, now);
    if (!p.caps || s.opening.valid() || now < s.retry) return;
    s.opening = std::async(std::launch::async, plug, p.kind);
  }
  void state(Slot &s, Clock::time_point now) {
    // In the order of Pad::buttons. The pads' touches go separately.
    static constexpr uint32_t bits[] = {
        0x1000,  0x2000,     0x4000,     0x8000,  0x100,   0x200,   0x40,       0x80,
        1,       2,          4,          8,       0x10,    0x20,    0x400,      0x200000,
        0x20000, 0x80000,    0x10000,    0x40000, 0x4100000, 0x8000000, 0,      0,
        0x10000000, 0x20000000, 0x1000000, 0x2000000, 0x400000, 0x800000};
    auto &p = s.latest;
    auto &d = s.device;
    State x{};
    x.id = d.id;
    for (unsigned i = 0; i < std::size(bits); ++i)
      if (p.buttons >> i & 1) x.buttons |= bits[i];
    // Only a Steam Controller has the upper ones. The last says that they are known.
    x.buttons = d.profile == steam ? x.buttons | 0x40000000 : x.buttons & 0x3fffff;
    x.lx = p.lx, x.ly = p.ly, x.rx = p.rx, x.ry = p.ry;
    x.lt = p.lt, x.rt = p.rt;
    DWORD error = 0;
    auto put = [&](DWORD op, auto request) {
      request.id = d.id;
      if (!error) error = d.call(op, request);
    };
    if (d.profile != xboxSeries) {
      for (uint8_t i = 0; i < 2; ++i) {
        bool on = p.buttons >> (22 + i) & 1;
        Touch f{};
        f.finger = i, f.event = !on ? 2 : s.touched[i] ? 3 : 1;
        f.x = p.touch[i][0], f.y = p.touch[i][1], f.pressure = p.touch[i][2];
        if (on || s.touched[i]) put(touch, f);
        s.touched[i] = on;
      }
      // All zero: this controller has no such sensor, or it rests in a menu.
      auto sensor = [&](uint8_t kind, const int16_t (&v)[3], int64_t full) {
        if (!v[0] && !v[1] && !v[2] && kind == 1) return;
        Motion m{};
        m.kind = kind;
        for (int i = 0; i < 3; ++i) m.axes[i] = int32_t(v[i] * full / 32768);
        put(motion, m);
      };
      sensor(1, p.accel, 4 * 9807);
      sensor(2, p.gyro, 2000 * 1000);
    }
    put(submit, x); // last, so that a report carries it all
    // Sleep removes the driver's pads. The next sample plugs in a new one.
    if (error) {
      fprintf(stderr, "Virtual controller lost (%lu)\n", error);
      drop(s);
      s.retry = now + std::chrono::seconds(1);
    }
  }
  void drop(Slot &s) {
    if (s.device) note("Removed Laminar Pad %d\n", int(&s - slots.data()) + 1);
    s.device = {};
    s.level = s.told = {};
    s.touched[0] = s.touched[1] = false;
  }
  // Call often. A motor's strength lasts at most 255 ms, so repeat it while the
  // game's rumble lasts. send(Feel).
  template <class Send> void service(Send send, Clock::time_point now = Clock::now()) {
    using std::chrono::milliseconds;
    for (auto &s : slots) {
      auto index = uint8_t(&s - slots.data());
      auto tell = [&](uint8_t kind, const uint8_t *bytes, uint8_t n) {
        Feel f{index, kind, n, {}};
        memcpy(f.data, bytes, n);
        send(f);
      };
      if (s.opening.valid() && s.opening.wait_for(milliseconds(0)) == std::future_status::ready) {
        s.device = s.opening.get();
        if (!s.device) s.retry = now + std::chrono::seconds(10);
        if (s.device) {
          note("Created Laminar Pad %d, type %u\n", index + 1, s.device.profile);
          state(s, now);
        }
      }
      if (!s.device) continue;
      if (now > s.until) {
        drop(s);
        continue;
      }
      if (now - s.polled < milliseconds(4)) continue;
      s.polled = now;
      Poll ask{};
      ask.id = s.device.id;
      Feedback f{};
      // A Steam Controller's reports queue in the driver; the rest is one state.
      for (int i = 0; i < 16 && !s.device.call(poll, ask, &f); ++i) {
        if (f.type == 4 && f.length == 8) {
          for (int m = 0; m < 4; ++m) s.level[m] = uint8_t(f.motors[m] >> 8);
        } else if (f.type == 5 && f.length == sizeof f.play) {
          s.level = {uint8_t(f.play.motors[0] >> 8), uint8_t(f.play.motors[1] >> 8), 0, 0};
          if (f.play.valid & 1) tell(3, f.play.light, 3);
          if (f.play.valid & 4) tell(4, &f.play.players, 1);
          if (f.play.valid & 2) tell(5, f.play.triggers, 22);
        } else if (f.type == 6 && f.length == sizeof f.steam && f.steam.length <= sizeof f.steam.report) {
          tell(2, f.steam.report, f.steam.length);
          continue;
        }
        if (s.device.profile != steam) break;
      }
      auto since = now - s.sent;
      if (s.level == s.told ? !s.playing() || since < milliseconds(200) : since < milliseconds(16)) continue;
      uint8_t motors[5] = {s.level[0], s.level[1], s.level[2], s.level[3], uint8_t(s.playing() ? 250 : 1)};
      tell(1, motors, 5);
      s.told = s.level;
      s.sent = now;
    }
  }
};
} // namespace pads
