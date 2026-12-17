#define LAMINAR_NOTE_STDERR
// The virtual DualSense with Linux's real PlayStation driver, read and written
// as games do. Needs root and loads two kernel modules: linux_dualsense.sh.
#include <algorithm>
#include <array>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dirent.h>
#include <fcntl.h>
#include <linux/hidraw.h>
#include <linux/input.h>
#include <string>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <thread>
#include <unistd.h>
#include <vector>
#include "Feel.h"
#include "../../hosts/linux/pad.h"

static int failed;
static void check(bool ok, const char *what) {
  printf("%s %s\n", ok ? "ok  " : "FAIL", what);
  failed += !ok;
}
static void need(bool ok, const char *what) {
  check(ok, what);
  if (!ok) exit(1);
}
// The new input device with this name.
static int input(const std::string &name) {
  int found = -1;
  auto dir = opendir("/dev/input");
  while (auto e = dir ? readdir(dir) : nullptr) {
    if (strncmp(e->d_name, "event", 5)) continue;
    int f = open((std::string("/dev/input/") + e->d_name).c_str(), O_RDWR | O_NONBLOCK);
    char is[256]{};
    if (f >= 0 && ioctl(f, EVIOCGNAME(sizeof is - 1), is) > 0 && name == is) found = f;
    else if (f >= 0) close(f);
  }
  if (dir) closedir(dir);
  return found;
}
// Steam and SDL read the raw reports. The node is made here, in the container.
static int raw(const char *name) {
  int found = -1;
  auto dir = opendir("/sys/class/hidraw");
  while (auto e = dir ? readdir(dir) : nullptr) {
    unsigned major, minor;
    auto file = fopen((std::string("/sys/class/hidraw/") + e->d_name + "/dev").c_str(), "r");
    if (!file) continue;
    bool read = fscanf(file, "%u:%u", &major, &minor) == 2;
    fclose(file);
    auto info = fopen((std::string("/sys/class/hidraw/") + e->d_name + "/device/uevent").c_str(), "r");
    char text[1024]{};
    if (info) (void)!fread(text, 1, sizeof text - 1, info), fclose(info);
    if (!read || !strstr(text, name)) continue; // never another device
    unlink("/raw");
    if (!mknod("/raw", S_IFCHR | 0600, makedev(major, minor))) found = open("/raw", O_RDWR | O_NONBLOCK);
  }
  if (dir) closedir(dir);
  return found;
}
static input_absinfo axis(int f, int code) {
  input_absinfo a{};
  ioctl(f, EVIOCGABS(code), &a);
  return a;
}

int main() {
  using namespace std::chrono_literals;
  setvbuf(stdout, nullptr, _IOLBF, 0);
  std::string name = "Laminar DualSense 1";
  need(input(name) < 0, "none is there yet");
  std::vector<Feel> felt;
  {
    Pads pads;
    pads.node = "/dev/null"; // no Xbox pad in its place
    Pad p{};
    p.caps = 15, p.kind = 2, p.buttons = 1 | 1 << 23, p.lx = 16512, p.ly = 32767, p.rt = 20;
    p.touch[1][0] = p.touch[1][1] = 32768;
    p.accel[1] = 8192, p.gyro[0] = 4096; // 1 g, 250 degrees a second
    auto run = [&](auto time) {
      for (auto end = Pads::Clock::now() + time; Pads::Clock::now() < end; std::this_thread::sleep_for(4ms))
        pads.sample(p), pads.service([&](Feel f) { return felt.push_back(f), true; });
    };
    int pad = -1, motion = -1, touch = -1;
    auto from = Pads::Clock::now();
    for (int i = 0; i < 50 && (pad < 0 || motion < 0 || touch < 0) && pads.hid; ++i) {
      run(100ms);
      if (pad < 0) pad = input(name);
      if (motion < 0) motion = input(name + " Motion Sensors");
      if (touch < 0) touch = input(name + " Touchpad");
    }
    printf("bound %d, pad %d, motion %d, touchpad %d after %.1f s\n", pads.sony[0].bound, pad >= 0, motion >= 0, touch >= 0,
           std::chrono::duration<double>(Pads::Clock::now() - from).count());
    need(pads.sony[0].bound && pad >= 0 && motion >= 0 && touch >= 0, "the PlayStation driver makes all three devices");
    run(300ms);
    unsigned char keys[KEY_MAX / 8 + 1]{};
    ioctl(pad, EVIOCGKEY(sizeof keys), keys);
    auto held = [&](int code) { return keys[code / 8] >> code % 8 & 1; };
    printf("stick %d %d, trigger %d\n", axis(pad, ABS_X).value, axis(pad, ABS_Y).value, axis(pad, ABS_RZ).value);
    check(held(BTN_SOUTH) && !held(BTN_EAST) && axis(pad, ABS_X).value == 192 && !axis(pad, ABS_Y).value && axis(pad, ABS_RZ).value == 20,
          "buttons, sticks and triggers");
    auto g = axis(motion, ABS_Y), spin = axis(motion, ABS_RX);
    printf("%.3f g, %.1f degrees a second\n", double(g.value) / g.resolution, double(spin.value) / spin.resolution);
    check(abs(double(g.value) / g.resolution - 1) < .01 && abs(double(spin.value) / spin.resolution - 250) < 1, "motion in real units");
    printf("finger at %d %d\n", axis(touch, ABS_X).value, axis(touch, ABS_Y).value);
    check(axis(touch, ABS_X).value == 959 && axis(touch, ABS_Y).value == 539, "the finger");

    ff_effect effect{};
    effect.type = FF_RUMBLE, effect.id = -1;
    effect.u.rumble.strong_magnitude = 0x8000, effect.u.rumble.weak_magnitude = 0x4000;
    effect.replay.length = 400;
    check(!ioctl(pad, EVIOCSFF, &effect), "a game uploads a rumble");
    felt.clear();
    input_event play{};
    play.type = EV_FF, play.code = uint16_t(effect.id), play.value = 1;
    check(write(pad, &play, sizeof play) == sizeof play, "and plays it");
    run(1s);
    int most[2]{}, last = -1;
    for (auto &f : felt)
      if (f.kind == 1) most[0] = std::max<int>(most[0], f.data[0]), most[1] = std::max<int>(most[1], f.data[1]), last = f.data[0] | f.data[1];
    printf("motors %d %d, then %d\n", most[0], most[1], last);
    check(abs(most[0] - 128) < 3 && abs(most[1] - 64) < 3 && !last, "both motors come back, and stop");

    int h = raw(name.c_str());
    need(h >= 0, "its raw device opens, as Steam's would");
    uint8_t in[64]{};
    for (int i = 0; i < 50 && read(h, in, sizeof in) != 64; ++i) run(10ms);
    check(in[0] == 1 && in[1] == 192 && in[8] == 0x28, "raw reports");
    uint8_t calibration[41]{5};
    std::thread ask([&] { ioctl(h, HIDIOCGFEATURE(sizeof calibration), calibration); }); // the host below answers
    run(300ms);
    ask.join();
    check(!memcmp(calibration, DualSense::calibration, sizeof calibration), "its calibration");
    felt.clear();
    uint8_t out[48]{2, 4 | 8, 4};
    out[11] = 0x25, out[12] = 0x24, out[22] = 0x21, out[23] = 0xff;
    out[45] = 1, out[46] = 2, out[47] = 3;
    check(write(h, out, sizeof out) == sizeof out, "Steam can write to it");
    run(300ms);
    bool light = false, triggers = false;
    for (auto &f : felt) {
      light |= f.kind == 3 && f.data[0] == 1 && f.data[2] == 3;
      triggers |= f.kind == 5 && f.data[0] == 0x21 && f.data[11] == 0x25;
    }
    check(light && triggers, "the light and both trigger effects come back");
    for (int f : {pad, motion, touch, h}) close(f);
  }
  for (int i = 0; i < 20 && input(name) >= 0; ++i) std::this_thread::sleep_for(100ms);
  check(input(name) < 0, "it is gone afterwards");
  puts(failed ? "FAILED" : "Passed with Linux's own PlayStation driver");
  return failed != 0;
}
