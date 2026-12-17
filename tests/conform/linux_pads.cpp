#define LAMINAR_NOTE_STDERR
// The virtual controller's life on Linux, without /dev/uinput: when it appears,
// when it goes, and that nothing stays held. Run: tests/conform/linux_pads.sh
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cstdarg>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <vector>
#include <linux/uhid.h>
#include <linux/uinput.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include "Feel.h"

static int created, destroyed, answered;
static ff_effect upload{};
static int device(int, unsigned long request, ...) {
  va_list args;
  va_start(args, request);
  created += request == UI_DEV_CREATE;
  destroyed += request == UI_DEV_DESTROY;
  if (request == UI_BEGIN_FF_UPLOAD) va_arg(args, uinput_ff_upload *)->effect = upload;
  if (request == UI_END_FF_UPLOAD) answered += va_arg(args, uinput_ff_upload *)->retval == 0;
  va_end(args);
  return 0;
}
static std::deque<input_event> game;
// What Linux's PlayStation driver asks and says, and what it was told.
static std::deque<uhid_event> driver;
static std::array<uint8_t, 64> report;
static std::array<size_t, 256> replies;
static uint8_t address;
static int plugged;
static std::atomic<int> unplugged; // on a thread of its own
static ssize_t request(int, void *p, size_t n) {
  if (n == sizeof(uhid_event)) {
    if (driver.empty()) return -1;
    *static_cast<uhid_event *>(p) = driver.front();
    driver.pop_front();
    return ssize_t(n);
  }
  if (game.empty()) return -1;
  *static_cast<input_event *>(p) = game.front();
  game.pop_front();
  return ssize_t(n);
}
static std::array<int, 0x300> held; // by code, keys and axes
static ssize_t record(int, const void *p, size_t n) {
  if (n == sizeof(uhid_event)) {
    auto &e = *static_cast<const uhid_event *>(p);
    plugged += e.type == UHID_CREATE2 && e.u.create2.product == 0x0ce6 && e.u.create2.rd_size == 273;
    unplugged += e.type == UHID_DESTROY;
    if (e.type == UHID_INPUT2 && e.u.input2.size == 64) memcpy(report.data(), e.u.input2.data, 64);
    auto &g = e.u.get_report_reply;
    if (e.type == UHID_GET_REPORT_REPLY && !g.err) replies[g.data[0]] = g.size;
    if (e.type == UHID_GET_REPORT_REPLY && g.data[0] == 9) address = g.data[1];
    return ssize_t(n);
  }
  auto &e = *static_cast<const input_event *>(p);
  if (e.type == EV_KEY) held[e.code] = e.value;
  if (e.type == EV_ABS) held[e.code] = e.value;
  return ssize_t(n);
}
#define ioctl device
#define write record
#define read request
#include "../../hosts/linux/pad.h"

static void check(bool ok, const char *what) {
  if (!ok) fprintf(stderr, "FAIL %s\n", what), exit(1);
}
static int word(int at) { return int16_t(report[at] | report[at + 1] << 8); }
static void playStation() {
  using namespace std::chrono_literals;
  auto t = Pads::Clock::now();
  Pads pads;
  pads.node = pads.hid = "/dev/null";
  Pad p{};
  p.caps = 15, p.kind = 2;
  p.lx = 32767, p.ly = 32767, p.rt = 255;
  p.buttons = 1 | 1 << 8 | 1 << 11 | 1 << 14 | 1 << 20 | 1 << 23; // cross, up right, PS, pad click, second finger
  p.touch[1][0] = p.touch[1][1] = 65535;
  p.accel[1] = 8192;                // 1 g
  p.gyro[0] = 1024, p.gyro[2] = -32768; // 62.5 and -2000 degrees a second
  int xbox = created;
  pads.sample(p, t);
  check(plugged == 1 && created == xbox, "a PlayStation controller appears as one");
  check(report[0] == 1 && report[1] == 255 && report[2] == 0 && report[3] == 128 && report[6] == 255, "its sticks");
  check(report[8] == 0x21 && report[9] == 8 && report[10] == 3, "its buttons");
  check(word(24) == 10000 && word(16) == 1250 && word(20) == -32768, "its motion");
  check(report[33] == 0x80 && report[37] == 1, "one finger is down");
  check((report[38] | (report[39] & 15) << 8) == 1919 && (report[39] >> 4 | report[40] << 4) == 1079, "at the corner");

  std::vector<Feel> felt;
  bool full = false; // the way to the viewer
  auto send = [&](Feel f) { return !full && (felt.push_back(f), true); };
  auto gone = [&](int n) {
    for (int i = 0; i < 1000 && unplugged < n; ++i) std::this_thread::sleep_for(1ms);
    return unplugged == n;
  };
  for (uint8_t id : {5, 9, 0x20}) {
    uhid_event e{};
    e.type = UHID_GET_REPORT, e.u.get_report.rnum = id;
    driver.push_back(e);
  }
  pads.service(send, t + 1s);
  check(replies[5] == 41 && replies[9] == 20 && replies[0x20] == 64, "the driver gets what it asks");
  auto say = [&](std::initializer_list<std::pair<int, int>> bytes) {
    uhid_event e{};
    e.type = UHID_OUTPUT, e.u.output.size = 48, e.u.output.data[0] = 2;
    for (auto [at, v] : bytes) e.u.output.data[at] = uint8_t(v);
    driver.push_back(e);
  };
  say({{1, 3}, {3, 20}, {4, 200}});
  say({{2, 4}, {45, 1}, {46, 2}, {47, 3}});
  // A weapon in the right trigger, from zone 2 to 5.
  say({{1, 4}, {11, 0x25}, {12, 0x24}});
  pads.service(send, t + 2s);
  check(felt.size() == 3 && felt[0].kind == 3 && felt[0].data[2] == 3, "the light");
  check(felt[1].kind == 5 && felt[1].length == 22 && felt[1].data[11] == 0x25 && !felt[1].data[0], "the triggers");
  check(felt[2].kind == 1 && felt[2].data[0] == 200 && felt[2].data[1] == 20, "both motors, also after the light");
  auto pull = [&](int v) { return p.rt = uint8_t(v), pads.sample(p, t + 2s), report[42] >> 4; };
  check(!pull(0) && pull(80) == 1 && pull(200) == 2 && pull(100) == 2 && !pull(10), "a game sees the weapon fire");
  say({});
  pads.service(send, t + 3s);
  check(felt.size() == 4 && !felt[3].data[0] && !felt[3].data[1], "an empty report stops the motors");

  full = true;
  say({{1, 4}, {11, 5}});
  pads.service(send, t + 3s);
  full = false;
  pads.service(send, t + 3s + 200ms);
  check(felt.size() == 5 && felt[4].kind == 5 && felt[4].data[11] == 5, "a trigger let go is told again until it went");
  say({{1, 3}, {4, 200}});
  for (auto s = 4s; s < 20s; s += 1s) pads.service(send, t + s);
  check(!felt.back().data[0] && felt.back().kind == 1, "a game that crashed does not rumble for ever");

  p.kind = 1;
  pads.sample(p, t + 3s);
  check(gone(1) && created == xbox + 1, "an Xbox controller in its place");
  p.kind = 4;
  pads.sample(p, t + 4s);
  check(plugged == 2 && destroyed == xbox, "and back");
  uint8_t before = address;
  uhid_event again{};
  again.type = UHID_GET_REPORT, again.u.get_report.rnum = 9;
  pads.sony[0].bound = false;
  driver = {again};
  pads.service(send, t + 4s);
  check(address != before, "with another address, as the first may still be there");
  pads.sony[0].bound = false;
  pads.service(send, t + 8s);
  pads.sample(p, t + 8s);
  check(gone(2) && created == xbox + 2, "without its driver it is an Xbox one");
  // The driver takes the first and then refuses the second.
  Pads two;
  two.node = two.hid = "/dev/null";
  Pad q = p;
  p.index = 0, q.index = 1;
  two.sample(p, t);
  uhid_event asks{}, stops{};
  asks.type = UHID_GET_REPORT, asks.u.get_report.rnum = 5, stops.type = UHID_STOP;
  driver = {asks};
  two.service(send, t);
  two.sample(q, t);
  two.sony[1].bound = true;
  driver.clear();
  two.sony[1].service(1, [](auto...) { return true; }, t);
  driver = {stops};
  two.sony[1].service(1, [](auto...) { return true; }, t);
  two.service(send, t + 4s);
  two.sample(q, t + 4s), two.sample(p, t + 4s);
  check(two.sony[0] && !two.sony[1] && two.fd[1] >= 0, "one refused controller leaves the other alone");
  Pads none;
  none.node = "/dev/null", none.hid = "/dev/nothing";
  none.sample(p, t);
  check(created == xbox + 4, "also without /dev/uhid");
}
int main() {
  using namespace std::chrono_literals;
  auto t = Pads::Clock::now();
  Pad on{};
  on.caps = 15;
  on.lx = 32767;
  on.buttons = 1;
  Pad off{};
  {
    Pads pads;
    pads.node = "/dev/null";
    pads.sample(off, t);
    pads.expire(t);
    check(!created, "an empty slot makes no controller");
    pads.sample(on, t);
    check(created == 1 && held[BTN_A] == 1 && held[ABS_X] > 32000, "a controller appears with its state");
    // A viewer that lost it for a moment: at rest at once, still there after.
    pads.sample(off, t + 1s);
    check(!held[BTN_A] && !held[ABS_X], "nothing stays held");
    pads.expire(t + 3s);
    pads.sample(on, t + 3s);
    check(created == 1 && !destroyed, "a short absence keeps the controller");
    // Unplugged from the viewer, with the packet repeated.
    for (auto s = 4s; s <= 6s; s += 1s) pads.sample(off, t + s);
    pads.expire(t + 8s);
    check(destroyed == 1, "a controller that left is removed");
    pads.sample(off, t + 9s);
    check(created == 1, "a late empty state does not bring it back");
    pads.sample(on, t + 10s);
    check(created == 2, "it comes back when plugged in again");
    // The packet that says it left was lost.
    pads.expire(t + 19s);
    check(destroyed == 1, "ten seconds without news are allowed");
    pads.expire(t + 21s);
    check(destroyed == 2 && !held[BTN_A] && !held[ABS_X], "then it is removed, at rest");
    pads.sample(on, t + 22s);
  }
  check(created == 3 && destroyed == 3, "the end of a session removes it");
  {
    Pads pads;
    pads.node = "/dev/null";
    Pad older = on;
    older.caps = 7;
    pads.sample(older, t);
    pads.sample(off, t + 1s);
    pads.expire(t + 60s);
    check(destroyed == 3, "an older viewer's open menu keeps it");
    pads.expire(t + 62s);
    check(destroyed == 4, "for a minute");
  }

  Pads pads;
  pads.node = "/dev/null";
  pads.sample(on, t);
  int pulses = 0, level = -1;
  auto send = [&](Feel f) {
    check(!f.index && f.kind == 1 && f.length == 5 && !f.data[1], "only the strong motor, on the first");
    ++pulses, level = f.data[0];
    return true;
  };
  auto ask = [](int type, int code, int value) {
    input_event e{};
    e.type = type, e.code = code, e.value = value;
    game.push_back(e);
  };
  upload.type = FF_RUMBLE;
  upload.id = 2;
  upload.u.rumble.strong_magnitude = 0x8000;
  upload.replay.length = 500;
  ask(EV_UINPUT, UI_FF_UPLOAD, 1);
  pads.service(send, t);
  check(answered == 1 && !pulses, "an upload is answered and plays nothing yet");
  ask(EV_FF, 2, 1);
  for (auto ms = 0ms; ms <= 480ms; ms += 4ms) pads.service(send, t + 1s + ms);
  check(pulses == 3 && level == 0x80, "a half second rumble is repeated while it lasts");
  for (auto ms = 484ms; ms <= 900ms; ms += 4ms) pads.service(send, t + 1s + ms);
  check(pulses == 4 && !level, "then stops once");
  upload.replay.length = 0;
  ask(EV_UINPUT, UI_FF_UPLOAD, 2);
  ask(EV_FF, 2, 1);
  pads.service(send, t + 3s);
  pads.service(send, t + 9s);
  check(level == 0x80, "no length means until stopped");
  ask(EV_FF, 2, 0);
  pads.service(send, t + 10s);
  check(!level, "the game stops it");
  upload.type = FF_PERIODIC;
  ask(EV_UINPUT, UI_FF_UPLOAD, 3);
  pads.service(send, t + 11s);
  check(answered == 2, "other effects are refused");
  playStation();
  puts("Passed virtual controller lifetime, rumble and DualSense");
}
