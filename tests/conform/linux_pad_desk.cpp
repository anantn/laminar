// The other end of linux_pad_desk_session. On this private Xvfb the root
// window sees every press and release, even the two halves of a wheel click.
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <fcntl.h>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <linux/input.h>
#include <string>
#include <thread>
#include <unistd.h>
#include <X11/Xlib.h>
#include <X11/keysym.h>

using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;

struct Desktop {
  int dx = 0, drag = 0, moves = 0, edges = 0;
  int left = 0, right = 0, wheel = 0, enter = 0, arrow = 0, down = 0;

  void read(Display *d, int &x) {
    while (XPending(d)) {
      XEvent e;
      XNextEvent(d, &e);
      if (e.type == MotionNotify) {
        int step = e.xmotion.x_root - x;
        x += step;
        dx += step;
        if (e.xmotion.state & Button1Mask) drag += step;
        ++moves;
      } else if (e.type == ButtonPress || e.type == ButtonRelease) {
        ++edges;
        down += e.type == ButtonPress ? 1 : -1;
        if (e.type == ButtonRelease) continue;
        left += e.xbutton.button == 1;
        right += e.xbutton.button == 3;
        wheel += e.xbutton.button == 5;
      } else if (e.type == KeyPress || e.type == KeyRelease) {
        ++edges;
        down += e.type == KeyPress ? 1 : -1;
        if (e.type == KeyRelease) continue;
        auto sym = XLookupKeysym(&e.xkey, 0);
        enter += sym == XK_Return;
        arrow += sym == XK_Right;
      }
    }
  }
  void show(const char *phase) const {
    printf("%s: dx=%d drag=%d moves=%d button1=%d button3=%d wheel=%d Return=%d Right=%d edges=%d held=%d\n",
           phase, dx, drag, moves, left, right, wheel, enter, arrow, edges, down);
  }
};

// Check complete evdev reports. Y is positive down here. X up leaves only
// the right trigger held while the game closes its descriptor.
static bool play(int fd, Display *d, int &x, Desktop &desk) {
  struct Report {
    int a = 0, x = 0, right = 0, lx = 0, ly = 0, rx = 0, ry = 0, lt = 0, rt = 0;
    bool operator==(const Report &) const = default;
  };
  constexpr Report want[] = {
    {.rx = 16384}, {.rx = 16384, .rt = 255}, {.lt = 200}, {.ly = 32767},
    {.a = 1}, {.right = 1}, {},
    {.x = 1, .lx = -12000, .ly = -8000, .rx = 16000, .ry = 4000, .rt = 255}, {.rt = 255}
  };
  int axis[ABS_CNT]{}, key[KEY_CNT]{};
  size_t next = 0;
  auto end = Clock::now() + 20s;
  while (Clock::now() < end) {
    desk.read(d, x);
    input_event e{};
    while (read(fd, &e, sizeof e) == sizeof e) {
      if (e.type == EV_ABS && e.code < ABS_CNT) axis[e.code] = e.value;
      if (e.type == EV_KEY && e.code < KEY_CNT) key[e.code] = e.value;
      if (e.type != EV_SYN) continue;
      if (e.code == SYN_DROPPED) return puts("FAIL lost controller events"), false;
      if (e.code != SYN_REPORT) continue;
      Report got{key[BTN_A], key[BTN_X], axis[ABS_HAT0X], axis[ABS_X], axis[ABS_Y],
                 axis[ABS_RX], axis[ABS_RY], axis[ABS_Z], axis[ABS_RZ]};
      if (got == (next ? want[next - 1] : Report{})) continue;
      if (got != want[next]) {
        printf("FAIL pad report %zu: A=%d X=%d Right=%d left=(%d,%d) right=(%d,%d) LT=%d RT=%d\n",
               next + 1, got.a, got.x, got.right, got.lx, got.ly, got.rx, got.ry, got.lt, got.rt);
        return false;
      }
      if (++next == std::size(want)) return true;
    }
    if (errno != EAGAIN) return perror("read pad"), false;
    std::this_thread::sleep_for(2ms);
  }
  printf("FAIL timed out waiting for pad report %zu\n", next + 1);
  return false;
}

int main() {
  setbuf(stdout, nullptr);
  auto d = XOpenDisplay(":178");
  if (!d) return puts("FAIL Xvfb :178"), 1;
  Window root = DefaultRootWindow(d), child, screen;
  XSelectInput(d, root, PointerMotionMask | ButtonPressMask | ButtonReleaseMask | KeyPressMask | KeyReleaseMask);
  int x, y, wx, wy;
  unsigned mask;
  if (!XQueryPointer(d, root, &screen, &child, &x, &y, &wx, &wy, &mask)) return puts("FAIL pointer"), 1;
  Desktop desk;
  auto end = Clock::now() + 60s;
  while (!desk.enter && Clock::now() < end) {
    desk.read(d, x);
    std::this_thread::sleep_for(5ms);
  }
  // Right and its release follow Return within 200 ms.
  std::this_thread::sleep_for(500ms);
  desk.read(d, x);
  desk.show("desktop");
  if (desk.dx <= desk.drag || desk.drag <= 0 || desk.left != 1 || desk.right != 1 || !desk.wheel ||
      desk.enter != 1 || desk.arrow != 1 || desk.down)
    return puts("FAIL desktop controls"), 1;

  // Opening even to ask the name would tell the host a game has started.
  std::string path;
  for (const auto &entry : std::filesystem::directory_iterator("/sys/class/input")) {
    auto node = entry.path().filename().string();
    if (!node.starts_with("event")) continue;
    std::string name;
    std::getline(std::ifstream(entry.path() / "device/name"), name);
    if (name != "Laminar Pad 1") continue;
    if (!path.empty()) return puts("FAIL more than one Laminar Pad 1"), 1;
    path = "/dev/input/" + node;
  }
  if (path.empty()) return puts("FAIL no Laminar Pad 1"), 1;
  int fd = open(path.c_str(), O_RDONLY | O_NONBLOCK);
  if (fd < 0) return perror(path.c_str()), 1;
  Desktop game;
  bool ok = play(fd, d, x, game);
  XSync(d, False);
  game.read(d, x);
  close(fd);
  game.show(ok ? "game (all pad reports)" : "game (missing pad reports)");
  if (!ok) return 1;
  if (game.moves || game.edges) return puts("FAIL desktop input during game"), 1;

  // The host removes the node on Leave, after the viewer has released RT.
  Desktop back;
  end = Clock::now() + 20s;
  while (access(path.c_str(), F_OK) == 0 && Clock::now() < end) {
    back.read(d, x);
    std::this_thread::sleep_for(5ms);
  }
  XSync(d, False);
  back.read(d, x);
  back.show("back");
  if (back.dx <= 0 || back.edges) return puts("FAIL motion after game or held trigger clicked"), 1;
  return puts("Passed"), 0;
}
