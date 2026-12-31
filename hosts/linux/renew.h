// After an update of the package this program goes on from a file that isn't there any more, and nothing
// says so. The service starts a host again that ends, so one that nobody uses ends by itself, and no
// session does. Only in the service, whose unit sets LAMINAR_SERVICE: in a terminal it would be gone.
#pragma once
#include <atomic>
#include <chrono>
#include <climits>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <string_view>
#include <thread>
#include <unistd.h>

struct Renew {
  // Idle and up count sessions. Even one that comes and goes during starts() breaks the wait.
  static constexpr unsigned Admitted = 0, Streaming = 1, Ending = 2, Idle = 3;
  static inline std::atomic<unsigned> state{Idle};
  static_assert(decltype(state)::is_always_lock_free);
  static bool claim(unsigned was, unsigned next) {
    return was >= Idle && state.compare_exchange_strong(was, next);
  }
  struct Serving {
    const unsigned was = state;
    const bool admitted = claim(was, Admitted);
    Serving() = default;
    Serving(const Serving &) = delete;
    ~Serving() { if (admitted) state = was == UINT_MAX ? Idle : was + 1; }
  };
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
  // Steam and others that a viewer had started here (launch.rs) have sessions of their own.
  // When in doubt there are some.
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
  // Five checks ten seconds apart: longer than a lost viewer is waited for.
  unsigned last = Idle, idle = 0;
  // Until then a new device shows its code. A time, so that nothing can leave it set.
  using Clock = std::chrono::steady_clock;
  static inline std::atomic<Clock::rep> until{0};
  static void asked(int seconds) { until = (Clock::now() + std::chrono::seconds(seconds)).time_since_epoch().count(); }
  static bool asking() { return Clock::now().time_since_epoch().count() < until; }
  bool check(const std::string &path, auto busy, auto guests, auto starts) {
    unsigned now = state;
    if (now != last) last = now, idle = 0;
    if (path.empty() || now < Idle || busy() || asking() || guests()) return idle = 0, false;
    if (++idle < 5) return false;
    idle = 0;
    return starts(path) && !busy() && !asking() && claim(now, Ending);
  }
  static void watch(bool (*busy)() = [] { return false; }) {
    if (!service) return;
    std::thread([busy] {
      Renew renew;
      while (!renew.check(newer(), busy, guests, starts)) sleep(10);
      fprintf(stderr, "A newer version is installed. This one ends, and the service starts it\n");
      kill(getpid(), SIGTERM);
    }).detach();
  }
};
