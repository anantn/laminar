// Stands in for a game: waits for Laminar's virtual controller, rumbles it for
// a second when A is pressed, and expects it to go away.
#include <chrono>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <string>
#include <sys/ioctl.h>
#include <thread>
#include <unistd.h>

using namespace std::chrono_literals;
static int find(const char *want) {
  for (int i = 0; i < 64; ++i) {
    int f = open(("/dev/input/event" + std::to_string(i)).c_str(), O_RDWR | O_NONBLOCK);
    if (f < 0) continue;
    char name[64]{};
    ioctl(f, EVIOCGNAME(sizeof name - 1), name);
    if (!strcmp(name, want)) return f;
    close(f);
  }
  return -1;
}
int main(int argc, char **argv) {
  // With an argument, check the sticks sent by newcomer pads as well.
  bool sony = argc > 1 && !strcmp(argv[1], "dualsense");
  auto start = std::chrono::steady_clock::now();
  auto at = [&] { return std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count(); };
  int f = -1;
  while ((f = find(sony ? "Laminar DualSense 2" : "Laminar Pad 1")) < 0 && at() < 60) std::this_thread::sleep_for(100ms);
  if (f < 0) return puts("FAIL no controller"), 1;
  printf("%.1f s controller appeared\n", at());
  bool rumbled = false, sticks = argc == 1;
  while (at() < 90) {
    pollfd p{f, POLLIN, 0};
    poll(&p, 1, 200);
    input_event e{};
    ssize_t n;
    while ((n = read(f, &e, sizeof e)) == sizeof e)
      if (e.type == EV_KEY && e.code == BTN_A) {
        printf("%.1f s A %s\n", at(), e.value ? "down" : "up");
        if (!e.value || rumbled) continue;
        ff_effect effect{};
        effect.type = FF_RUMBLE;
        effect.id = -1;
        effect.u.rumble.strong_magnitude = 0x8000;
        effect.replay.length = 1000;
        if (ioctl(f, EVIOCSFF, &effect) < 0) return perror("rumble"), 1;
        input_event play{};
        play.type = EV_FF, play.code = effect.id, play.value = 1;
        rumbled = write(f, &play, sizeof play) == sizeof play;
      }
    if (rumbled && !sticks) {
      input_absinfo x{}, y{};
      if (!ioctl(f, EVIOCGABS(ABS_X), &x) && !ioctl(f, EVIOCGABS(ABS_RY), &y) &&
          x.value == (sony ? 192 : 16512) && y.value == (sony ? 0 : -32767)) {
        printf("left X %d, right Y %d\n", x.value, y.value);
        sticks = true;
      }
    }
    if (n < 0 && errno == ENODEV) {
      printf("%.1f s controller removed\n", at());
      if (!sticks) return puts("FAIL no sticks"), 1;
      return rumbled ? (puts("Passed"), 0) : (puts("FAIL no rumble"), 1);
    }
  }
  return puts("FAIL never removed"), 1;
}
