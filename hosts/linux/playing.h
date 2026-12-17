// Whether a program here has a controller open. Steam always does, for itself:
// a game that Steam starts opens the pad that Steam makes for it. Programs of
// other users, which are the system's own, cannot be seen.
#include <atomic>
#include <dirent.h>
#include <fstream>
#include <poll.h>
#include <sys/inotify.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sstream>
#include <thread>

struct Playing {
  std::atomic<bool> on{true}; // until the first look
  Playing() {
    if (pipe2(stop, O_CLOEXEC) == 0) worker = std::thread([this] { run(); });
  }
  ~Playing() {
    if (!worker.joinable()) return;
    close(stop[1]);
    worker.join();
    close(stop[0]);
  }
  static bool controller(dev_t dev) {
    if (major(dev) != 13) return false;
    if (minor(dev) < 32) return true; // js*
    std::ifstream f("/sys/dev/char/13:" + std::to_string(minor(dev)) + "/device/capabilities/key");
    std::string words, w;
    while (f >> w) words = w + ' ' + words; // lowest word first
    // BTN_JOYSTICK to BTN_THUMBR and beyond, 0x120 to 0x13f, end the fifth.
    std::istringstream in(words);
    for (int i = 0; i < 5; ++i)
      if (!(in >> w)) return false;
    return std::stoull(w, nullptr, 16) >> 32;
  }
  static bool look() {
    DIR *proc = opendir("/proc");
    if (!proc) return true;
    bool found = false;
    while (auto p = found ? nullptr : readdir(proc)) {
      if (!isdigit(p->d_name[0])) continue;
      auto at = std::string("/proc/") + p->d_name;
      std::string name;
      std::getline(std::ifstream(at + "/comm"), name);
      if (name == "steam") continue;
      DIR *fds = opendir((at + "/fd").c_str());
      if (!fds) continue;
      while (auto f = found ? nullptr : readdir(fds)) {
        struct stat s;
        found = fstatat(dirfd(fds), f->d_name, &s, 0) == 0 && S_ISCHR(s.st_mode) && controller(s.st_rdev);
      }
      closedir(fds);
    }
    closedir(proc);
    return found;
  }

private:
  int stop[2]{-1, -1};
  std::thread worker;
  void run() {
    int n = inotify_init1(IN_CLOEXEC | IN_NONBLOCK);
    pollfd p[]{{stop[0], 0, 0}, {n, POLLIN, 0}};
    for (;;) {
      bool told = inotify_add_watch(n, "/dev/input", IN_OPEN | IN_CLOSE | IN_CREATE | IN_ATTRIB) >= 0;
      on = look();
      // Without word of an opened device, look often.
      if (poll(p, 2, told ? 2000 : 250) < 0 && errno != EINTR) break;
      if (p[0].revents) break;
      if (!p[1].revents) continue;
      alignas(inotify_event) char buf[4096];
      for (ssize_t size; (size = read(n, buf, sizeof buf)) > 0;)
        for (char *at = buf; at < buf + size;) {
          auto e = reinterpret_cast<inotify_event *>(at);
          // Someone just opened one: no keys until we know who.
          struct stat s;
          if (e->mask & IN_OPEN && e->len && !stat((std::string("/dev/input/") + e->name).c_str(), &s) &&
              controller(s.st_rdev))
            on = true;
          at += sizeof *e + e->len;
        }
    }
    close(n);
  }
};
