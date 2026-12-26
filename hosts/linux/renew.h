// After an update of the package this program goes on from a file that isn't there any more, and nothing
// says so. The service starts a host again that ends, so one that nobody uses ends by itself, and no
// session does. Only in the service, whose unit sets LAMINAR_SERVICE: in a terminal it would be gone.
#pragma once
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <thread>
#include <unistd.h>

struct Renew {
  // Taken out before any thread runs, so that no program started from here has it.
  static inline const bool service = [] {
    bool is = getenv("LAMINAR_SERVICE");
    unsetenv("LAMINAR_SERVICE");
    return is;
  }();
  // Another program is where this one was. After a removal nothing is.
  static std::string newer() {
    char path[4096];
    auto n = readlink("/proc/self/exe", path, sizeof path);
    std::string was(path, n > 0 ? n : 0);
    constexpr std::string_view gone = " (deleted)";
    if (!was.ends_with(gone)) return "";
    was.resize(was.size() - gone.size());
    return access(was.c_str(), X_OK) ? "" : was;
  }
  // Steam and others that a viewer had started here (launch.rs) have sessions of their own, but
  // would end with the service. When in doubt there are some.
  static bool guests() {
    std::ifstream mine("/proc/self/cgroup");
    std::string at;
    while (std::getline(mine, at) && !at.starts_with("0::")) {}
    std::ifstream all("/sys/fs/cgroup" + at.substr(std::min<size_t>(at.size(), 3)) + "/cgroup.procs");
    bool found = false;
    for (pid_t pid; all >> pid;) {
      found |= pid == getpid();
      if (auto s = getsid(pid); s != getsid(0) && s != -1) return true;
    }
    return !found;
  }
  // Without arguments it says how it is used and ends with 1. With a library missing it doesn't.
  static bool starts(const std::string &path) {
    if (path.find('\'') != path.npos) return false;
    int said = system(("timeout 10 '" + path + "' >/dev/null 2>&1 </dev/null").c_str());
    return WIFEXITED(said) && WEXITSTATUS(said) == 1;
  }
  // Longer than a lost viewer is waited for, and than the package takes for its other files.
  static void watch(bool (*busy)()) {
    if (!service) return;
    std::thread([busy] {
      for (int idle = 0;; sleep(10)) {
        auto path = newer();
        idle = path.empty() || busy() || guests() ? 0 : idle + 1;
        if (idle < 5) continue;
        if (starts(path) && !busy()) break;
        idle = 0;
      }
      fprintf(stderr, "A newer version is installed. This one ends, and the service starts it\n");
      kill(getpid(), SIGTERM);
    }).detach();
  }
};
