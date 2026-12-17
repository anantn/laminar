#pragma once
// A PlayStation 5 controller through /dev/uhid. Linux's own driver for it and
// Steam take it for a real one: gyro, touchpad, lights and trigger effects.
// The descriptor and the feature reports come from Punktfunk (MIT, Copyright
// (c) 2026 unom - Enrico Bühler), which credits inputtino for them (MIT,
// Copyright (c) 2021-2024 Games on Whales), both under this licence:
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
#include <algorithm>
#include <array>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <linux/uhid.h>
#include <thread>
#include <unistd.h>
#include <utility>

struct DualSense {
  using Clock = std::chrono::steady_clock;
  static constexpr uint8_t descriptor[] = {
      0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x09, 0x33,
      0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x06, 0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x20,
      0x95, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x39, 0x15, 0x00, 0x25, 0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65,
      0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x65, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x0f, 0x15, 0x00, 0x25,
      0x01, 0x75, 0x01, 0x95, 0x0f, 0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x21, 0x95, 0x0d, 0x81, 0x02, 0x06, 0x00,
      0xff, 0x09, 0x22, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x34, 0x81, 0x02, 0x85, 0x02, 0x09, 0x23,
      0x95, 0x2f, 0x91, 0x02, 0x85, 0x05, 0x09, 0x33, 0x95, 0x28, 0xb1, 0x02, 0x85, 0x08, 0x09, 0x34, 0x95, 0x2f,
      0xb1, 0x02, 0x85, 0x09, 0x09, 0x24, 0x95, 0x13, 0xb1, 0x02, 0x85, 0x0a, 0x09, 0x25, 0x95, 0x1a, 0xb1, 0x02,
      0x85, 0x20, 0x09, 0x26, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x21, 0x09, 0x27, 0x95, 0x04, 0xb1, 0x02, 0x85, 0x22,
      0x09, 0x40, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x80, 0x09, 0x28, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x81, 0x09, 0x29,
      0x95, 0x3f, 0xb1, 0x02, 0x85, 0x82, 0x09, 0x2a, 0x95, 0x09, 0xb1, 0x02, 0x85, 0x83, 0x09, 0x2b, 0x95, 0x3f,
      0xb1, 0x02, 0x85, 0x84, 0x09, 0x2c, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x85, 0x09, 0x2d, 0x95, 0x02, 0xb1, 0x02,
      0x85, 0xa0, 0x09, 0x2e, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xe0, 0x09, 0x2f, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf0,
      0x09, 0x30, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf1, 0x09, 0x31, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf2, 0x09, 0x32,
      0x95, 0x0f, 0xb1, 0x02, 0x85, 0xf4, 0x09, 0x35, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf5, 0x09, 0x36, 0x95, 0x03,
      0xb1, 0x02, 0xc0,
  };
  // 20 units per degree a second and 10000 per g.
  static constexpr uint8_t calibration[] = {
      0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x27, 0xf0, 0xd8, 0x10, 0x27, 0xf0, 0xd8, 0x10, 0x27, 0xf0,
      0xd8, 0xf4, 0x01, 0xf4, 0x01, 0x10, 0x27, 0xf0, 0xd8, 0x10, 0x27, 0xf0, 0xd8, 0x10, 0x27, 0xf0, 0xd8, 0x0b,
      0x00, 0x00, 0x00, 0x00, 0x00,
  };
  static constexpr uint8_t firmware[] = {
      0x20, 0x4a, 0x75, 0x6e, 0x20, 0x31, 0x39, 0x20, 0x32, 0x30, 0x32, 0x33, 0x31, 0x34, 0x3a, 0x34, 0x37, 0x3a,
      0x33, 0x34, 0x03, 0x00, 0x44, 0x00, 0x08, 0x02, 0x00, 0x01, 0x36, 0x00, 0x00, 0x01, 0xc1, 0xc8, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99, 0x09, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x0b, 0x00,
      0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
  };

  int fd = -1;
  bool bound = false; // the PlayStation driver has asked for what it needs
  Clock::time_point made{};
  uint8_t sequence = 0;
  std::array<uint8_t, 2> level{};     // low, high
  Clock::time_point until{};          // a game that crashed never stops the motors
  std::array<uint8_t, 22> triggers{}; // left, then right
  bool fired[2]{};
  bool second = false; // which of its two addresses
  bool untold = false; // the triggers changed and the viewer does not know yet
  Clock::time_point told{};

  explicit operator bool() const { return fd >= 0; }
  bool put(const uhid_event &e) { return write(fd, &e, sizeof e) == ssize_t(sizeof e); }

  bool open(const char *node, unsigned slot, Clock::time_point now) {
    int f = ::open(node, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (f < 0) return false;
    bool other = !second;
    *this = {};
    second = other;
    fd = f;
    made = now;
    uhid_event e{};
    e.type = UHID_CREATE2;
    auto &c = e.u.create2;
    snprintf(reinterpret_cast<char *>(c.name), sizeof c.name, "Laminar DualSense %u", slot + 1);
    memcpy(c.rd_data, descriptor, c.rd_size = sizeof descriptor);
    c.bus = BUS_USB, c.vendor = 0x054c, c.product = 0x0ce6, c.version = 0x0100;
    if (put(e)) return true;
    close();
    return false;
  }
  void close() {
    if (fd < 0) return;
    // The kernel holds this up while a game waits for another controller's
    // answer, which comes from the thread we are on.
    std::thread([f = std::exchange(fd, -1)] {
      uhid_event e{};
      e.type = UHID_DESTROY;
      (void)!write(f, &e, sizeof e);
      ::close(f);
    }).detach();
  }

  void state(const Pad &p, Clock::time_point now = Clock::now()) {
    uhid_event e{};
    e.type = UHID_INPUT2;
    e.u.input2.size = 64;
    auto r = e.u.input2.data;
    auto on = [&](int bit) { return p.buttons >> bit & 1; };
    auto bits = [&](std::initializer_list<int> from) {
      uint8_t v = 0, i = 0;
      for (int bit : from) v |= (bit >= 0 && on(bit)) << i++;
      return v;
    };
    auto stick = [](int v) { return uint8_t((std::clamp(v, -32768, 32767) + 32768) >> 8); };
    r[0] = 1;
    r[1] = stick(p.lx), r[2] = stick(-p.ly), r[3] = stick(p.rx), r[4] = stick(-p.ry);
    r[5] = p.lt, r[6] = p.rt;
    r[7] = ++sequence;
    // The D-pad's eight directions clockwise from up, 8 at rest.
    static constexpr uint8_t hat[] = {5, 4, 3, 6, 8, 2, 7, 0, 1};
    r[8] = hat[(1 + int(on(8)) - int(on(9))) * 3 + 1 + int(on(11)) - int(on(10))];
    r[8] |= bits({2, 0, 1, 3}) << 4; // square, cross, circle, triangle
    r[9] = bits({4, 5, 24, 25, 13, 12, 6, 7});
    r[9] |= (p.lt > 0) << 2 | (p.rt > 0) << 3;
    r[10] = bits({14, 20});
    auto word = [&](int at, int v) {
      v = std::clamp(v, -32768, 32767);
      r[at] = uint8_t(v), r[at + 1] = uint8_t(v >> 8);
    };
    // At rest gravity still pulls: all zero would be free fall.
    bool still = !p.accel[0] && !p.accel[1] && !p.accel[2];
    for (int i = 0; i < 3; ++i) {
      word(16 + 2 * i, p.gyro[i] * 10000 / 8192);
      word(22 + 2 * i, still ? (i == 1) * 10000 : p.accel[i] * 10000 / 8192);
    }
    // The motion sensors' clock, three ticks a microsecond.
    std::chrono::duration<int64_t, std::ratio<1, 3000000>> since =
        std::chrono::duration_cast<decltype(since)>(now.time_since_epoch());
    auto ticks = uint32_t(since.count());
    memcpy(r + 28, &ticks, 4);
    r[32] = 0x14; // temperature
    for (int i = 0; i < 2; ++i) {
      auto t = r + 33 + 4 * i;
      unsigned x = p.touch[i][0] * 1919u / 65535, y = p.touch[i][1] * 1079u / 65535;
      t[0] = uint8_t(i | (on(22 + i) ? 0 : 0x80));
      t[1] = uint8_t(x), t[2] = uint8_t(x >> 8 | y << 4), t[3] = uint8_t(y >> 4);
    }
    r[42] = position(1, p.rt), r[43] = position(0, p.lt);
    r[53] = 0x2a, r[54] = 0x18; // charged, on USB
    put(e);
  }

  // Where the trigger stands in the effect that the game set. Some games fire
  // when it passes the end of a weapon's resistance.
  uint8_t position(int side, uint8_t pull) {
    auto effect = triggers.data() + 11 * side;
    unsigned zones = (effect[1] | effect[2] << 8) & 0x3ff, zone = pull * 10 / 256;
    if (!zones) return 9;
    unsigned start = unsigned(__builtin_ctz(zones)), stop = 31 - unsigned(__builtin_clz(zones));
    if (effect[0] == 0x25) {
      fired[side] = zone >= stop || (fired[side] && zone >= start);
      return uint8_t((fired[side] ? 2 : zone >= start) << 4 | stop);
    }
    if (effect[0] == 0x21 || effect[0] == 0x26) return uint8_t((zones >> zone & 1) << 4 | start);
    return 0;
  }

  // Answer the driver, which waits for that, and pass on what a game sends.
  // tell(kind, bytes, count) as in Feel, false if it could not go.
  template <class Tell> void service(unsigned slot, Tell tell, Clock::time_point now) {
    uhid_event e;
    while (read(fd, &e, sizeof e) > 0) {
      if (e.type == UHID_GET_REPORT) {
        // Each controller needs its own address, last byte first. The driver
        // refuses one that a controller still being removed has.
        uint8_t pairing[20] = {9, uint8_t(slot + 1 + 16 * second), 'm', 'a', 'L', 0, 2, 8, 0x25};
        uhid_event a{};
        a.type = UHID_GET_REPORT_REPLY;
        auto &g = a.u.get_report_reply;
        g.id = e.u.get_report.id;
        auto with = [&](const uint8_t *bytes, size_t n) { memcpy(g.data, bytes, g.size = uint16_t(n)); };
        switch (e.u.get_report.rnum) {
        case 5: with(calibration, sizeof calibration); break;
        case 9: with(pairing, sizeof pairing); break;
        case 0x20: with(firmware, sizeof firmware); break;
        default: g.err = EIO;
        }
        bound = true;
        put(a);
      } else if (e.type == UHID_SET_REPORT) {
        uhid_event a{};
        a.type = UHID_SET_REPORT_REPLY;
        a.u.set_report_reply.id = e.u.set_report.id;
        put(a);
      } else if (e.type == UHID_OUTPUT && e.u.output.size >= 48 && e.u.output.data[0] == 2) {
        output(e.u.output.data, tell, now);
      } else if (e.type == UHID_STOP) {
        bound = false, made = now; // the driver gave up on it, or a better one takes over
      }
    }
    if (now >= until) level = {};
    if (untold && now - told >= std::chrono::milliseconds(100)) {
      told = now;
      untold = !tell(5, triggers.data(), 22);
    }
  }
  // A report says which of its parts count. One without any stops the motors.
  template <class Tell> void output(const uint8_t *r, Tell tell, Clock::time_point now) {
    if (r[1] & 3 || r[39] & 4 || !(r[1] | r[2] | r[39])) level = {r[4], r[3]}, until = now + std::chrono::seconds(10);
    if (r[2] & 4) tell(3, r + 45, 3);
    if (r[2] & 0x10) tell(4, r + 44, 1);
    auto side = [&](int i, const uint8_t *effect) {
      auto mine = triggers.data() + 11 * i;
      if (!memcmp(mine, effect, 11)) return false;
      memcpy(mine, effect, 11);
      fired[i] = false;
      return true;
    };
    bool changed = r[1] & 4 && side(1, r + 11);
    changed |= r[1] & 8 && side(0, r + 22);
    if (changed) untold = true, told = {};
  }
};
