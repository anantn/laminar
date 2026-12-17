// Virtual controllers, created on a slot's first sample: a DualSense for
// PlayStation ones where this computer can present it, else an Xbox 360 pad
// through uinput.
#include "note.h"
#include <cerrno>
#include <fcntl.h>
#include <linux/uinput.h>
#include <unistd.h>
#include "dualsense.h"

struct Pads {
  using Clock = std::chrono::steady_clock;
  std::array<int, 4> fd{-1, -1, -1, -1};
  std::array<Clock::time_point, 4> until{};
  std::array<uint8_t, 4> caps{};
  const char *node = "/dev/uinput", *hid = "/dev/uhid";
  bool warned = false;
  std::array<DualSense, 4> sony;
  std::array<bool, 4> plain{}; // no DualSense here: tried
  // Rumble effects a game uploaded to each pad, and which are playing.
  struct Effect {
    std::array<uint8_t, 2> level{}; // low, high
    uint16_t ms = 0, delay = 0; // 0 ms: until stopped
    Clock::time_point from{}, until{};
  };
  struct Motor {
    std::array<Effect, 16> effects{};
    uint8_t gain = 255;
    std::array<uint8_t, 2> sent{};
    Clock::time_point at{};
  };
  std::array<Motor, 4> motors{};
  ~Pads() {
    for (unsigned i = 0; i < 4; ++i) drop(i);
  }
  bool present(unsigned i) const { return sony[i] || fd[i] >= 0; }
  void drop(unsigned i) {
    if (!present(i)) return;
    state(i, Pad{}); // unplugging releases buttons, but not a held stick
    sony[i].close();
    if (fd[i] >= 0) {
      ioctl(fd[i], UI_DEV_DESTROY);
      close(fd[i]);
      fd[i] = -1;
    }
    motors[i] = {};
    note("Removed Laminar Pad %u\n", i + 1);
  }
  static void emit(int f, int type, int code, int value) {
    input_event e{};
    e.type = type;
    e.code = code;
    e.value = value;
    (void)!write(f, &e, sizeof e);
  }
  // Order matches the clients: south east west north, shoulders, sticks,
  // d-pad up down left right, start back guide.
  static constexpr int buttons[] = {BTN_A,     BTN_B,      BTN_X,      BTN_Y,     BTN_TL,
                                    BTN_TR,    BTN_THUMBL, BTN_THUMBR, 0,         0,
                                    0,         0,          BTN_START,  BTN_SELECT, BTN_MODE};
  int open(unsigned slot) {
    int f = ::open(node, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (f < 0) {
      if (!warned) perror(node);
      warned = true;
      return -1;
    }
    ioctl(f, UI_SET_EVBIT, EV_KEY);
    ioctl(f, UI_SET_EVBIT, EV_ABS);
    ioctl(f, UI_SET_EVBIT, EV_FF);
    ioctl(f, UI_SET_FFBIT, FF_RUMBLE);
    ioctl(f, UI_SET_FFBIT, FF_GAIN);
    for (int b : buttons)
      if (b) ioctl(f, UI_SET_KEYBIT, b);
    uinput_setup u{};
    u.ff_effects_max = motors[slot].effects.size();
    u.id = {BUS_USB, 0x045e, 0x028e, 0x0110};
    snprintf(u.name, sizeof u.name, "Laminar Pad %u", slot + 1);
    auto axis = [&](int code, int lo, int hi, int fuzz, int flat) {
      ioctl(f, UI_SET_ABSBIT, code);
      uinput_abs_setup a{};
      a.code = code;
      a.absinfo = {0, lo, hi, fuzz, flat, 0};
      ioctl(f, UI_ABS_SETUP, &a);
    };
    for (int code : {ABS_X, ABS_Y, ABS_RX, ABS_RY}) axis(code, -32768, 32767, 16, 128);
    axis(ABS_Z, 0, 255, 0, 0);
    axis(ABS_RZ, 0, 255, 0, 0);
    axis(ABS_HAT0X, -1, 1, 0, 0);
    axis(ABS_HAT0Y, -1, 1, 0, 0);
    if (ioctl(f, UI_DEV_SETUP, &u) < 0 || ioctl(f, UI_DEV_CREATE) < 0) {
      perror("uinput create");
      close(f);
      warned = true;
      return -1;
    }
    note("Created %s\n", u.name);
    return f;
  }
  // No caps: the controller left the viewer. A copy left behind would make the
  // same controller, now on this computer, player 2. Older viewers also send no
  // caps while their menu is open, so give those a minute.
  void sample(Pad p, Clock::time_point now = Clock::now()) {
    unsigned slot = p.index & 3;
    bool play = !plain[slot] && (p.kind == 2 || p.kind == 4);
    if (p.caps && present(slot) && play != bool(sony[slot])) drop(slot); // another controller in its place
    if (!present(slot) && (!p.caps || !create(slot, play, now))) return;
    if (p.caps) until[slot] = now + gone;
    else if (caps[slot]) until[slot] = now + (caps[slot] & 8 ? left : menu);
    caps[slot] = p.caps;
    state(slot, p);
  }
  bool create(unsigned slot, bool play, Clock::time_point now) {
    if (play) {
      if (sony[slot].open(hid, slot, now)) {
        note("Created Laminar DualSense %u\n", slot + 1);
        return true;
      }
      ordinary(slot, strerror(errno));
    }
    return !warned && (fd[slot] = open(slot)) >= 0;
  }
  void ordinary(unsigned slot, const char *why) {
    note("PlayStation controller %u appears as an Xbox one: %s: %s\n", slot + 1, hid, why);
    plain[slot] = true;
  }
  void state(unsigned slot, const Pad &p) {
    if (sony[slot]) sony[slot].state(p);
    if (fd[slot] >= 0) xbox(fd[slot], p);
  }
  static void xbox(int f, Pad p) {
    for (unsigned i = 0; i < 15; ++i)
      if (buttons[i]) emit(f, EV_KEY, buttons[i], p.buttons >> i & 1);
    auto bit = [&](int i) { return int(p.buttons >> i & 1); };
    emit(f, EV_ABS, ABS_HAT0X, bit(11) - bit(10));
    emit(f, EV_ABS, ABS_HAT0Y, bit(9) - bit(8));
    // Clients send up-positive Y; evdev sticks are down-positive.
    emit(f, EV_ABS, ABS_X, p.lx);
    emit(f, EV_ABS, ABS_Y, -std::max<int>(p.ly, -32767));
    emit(f, EV_ABS, ABS_RX, p.rx);
    emit(f, EV_ABS, ABS_RY, -std::max<int>(p.ry, -32767));
    emit(f, EV_ABS, ABS_Z, p.lt);
    emit(f, EV_ABS, ABS_RZ, p.rt);
    emit(f, EV_SYN, SYN_REPORT, 0);
  }
  // Answer the games' requests, which block them until then. A motor's strength
  // lasts at most 255 ms, so repeat it while an effect plays. send(Feel), false
  // if it could not go.
  template <class Send> void service(Send send, Clock::time_point now = Clock::now()) {
    using std::chrono::milliseconds;
    for (unsigned i = 0; i < 4; ++i) {
      if (!present(i)) continue;
      auto &m = motors[i];
      auto tell = [&](uint8_t kind, const uint8_t *bytes, uint8_t n) {
        Feel f{uint8_t(i), kind, n, {}};
        memcpy(f.data, bytes, n);
        return send(f);
      };
      std::array<uint8_t, 2> level{};
      if (sony[i]) {
        sony[i].service(i, tell, now);
        level = sony[i].level;
        if (!sony[i].bound && now - sony[i].made > std::chrono::seconds(3)) {
          ordinary(i, "no PlayStation driver");
          drop(i); // the next sample makes the other kind
          continue;
        }
      }
      input_event e;
      while (fd[i] >= 0 && read(fd[i], &e, sizeof e) == ssize_t(sizeof e)) {
        if (e.type == EV_UINPUT && e.code == UI_FF_UPLOAD) {
          uinput_ff_upload u{};
          u.request_id = e.value;
          if (ioctl(fd[i], UI_BEGIN_FF_UPLOAD, &u) < 0) continue;
          bool ok = u.effect.type == FF_RUMBLE && u.effect.id >= 0 && size_t(u.effect.id) < m.effects.size();
          if (ok) {
            auto &x = m.effects[u.effect.id];
            auto &r = u.effect.u.rumble;
            x.level = {uint8_t(r.strong_magnitude >> 8), uint8_t(r.weak_magnitude >> 8)};
            x.ms = u.effect.replay.length;
            x.delay = u.effect.replay.delay;
          }
          u.retval = ok ? 0 : -EINVAL;
          ioctl(fd[i], UI_END_FF_UPLOAD, &u);
        } else if (e.type == EV_UINPUT && e.code == UI_FF_ERASE) {
          uinput_ff_erase u{};
          u.request_id = e.value;
          if (ioctl(fd[i], UI_BEGIN_FF_ERASE, &u) < 0) continue;
          if (u.effect_id < m.effects.size()) m.effects[u.effect_id] = {};
          ioctl(fd[i], UI_END_FF_ERASE, &u);
        } else if (e.type == EV_FF && e.code == FF_GAIN) {
          m.gain = uint8_t(std::clamp(e.value, 0, 0xffff) >> 8);
        } else if (e.type == EV_FF && e.code < m.effects.size()) {
          auto &x = m.effects[e.code];
          x.from = now + milliseconds(x.delay);
          x.until = e.value <= 0 ? Clock::time_point{}
                    : !x.ms      ? Clock::time_point::max()
                                 : x.from + milliseconds(int64_t(x.ms) * e.value);
        }
      }
      for (auto &x : m.effects)
        if (now >= x.from && now < x.until)
          for (int k = 0; k < 2; ++k) level[k] = std::max(level[k], uint8_t(x.level[k] * m.gain / 255));
      auto since = now - m.at;
      bool playing = level[0] || level[1];
      if (level == m.sent ? !playing || since < milliseconds(200) : since < milliseconds(16)) continue;
      uint8_t both[5] = {level[0], level[1], 0, 0, uint8_t(playing ? 250 : 1)};
      tell(1, both, 5);
      m.sent = level;
      m.at = now;
    }
  }
  // A present controller repeats its state every 80 ms, and the one packet that
  // says it left can be lost. Ten seconds rides out a reconnecting network.
  static constexpr std::chrono::seconds gone{10}, left{3}, menu{60};
  void expire(Clock::time_point now = Clock::now()) {
    for (unsigned i = 0; i < 4; ++i)
      if (now > until[i]) drop(i);
  }
};
