// What the Linux hosts keep for a viewer that may come straight back.
#pragma once
#include "vault.h"
#include <condition_variable>
#include <thread>

struct Return {
  std::chrono::steady_clock::time_point until{};
  std::jthread timer;
  void keep(unsigned ms) { until = std::chrono::steady_clock::now() + std::chrono::milliseconds(ms); }
  void left(Live *live) {
    auto left = live_left(live);
    auto silent = live_silent_ms(live);
    keep(left == 1 ? 0 : left ? KEEP_MS : silent < KEEP_MS ? KEEP_MS - silent : 0);
  }
  void backLater(auto back, bool (*defer)() = nullptr) {
    timer = std::jthread([back, defer, until = until](std::stop_token stop) {
      std::mutex m;
      std::unique_lock lock(m);
      std::condition_variable_any wake;
      wake.wait_until(lock, stop, until, [] { return false; });
      while (!stop.stop_requested() && defer && defer())
        wake.wait_for(lock, stop, std::chrono::milliseconds(250), [] { return false; });
      if (!stop.stop_requested()) back();
    });
  }
  void stay() { timer = {}; }
};

// A second host takes the one pairing through a pipe. Only the first reads the file.
static bool further(Live *live, Settings &s, const Vault &vault, const char *beside, std::string arguments) {
  if (beside) return live_beside_serve(live, &s, [] { raise(SIGTERM); }) >= 0;
  static const Vault *file = &vault;
  live_beside(arguments.c_str(), [](Settings *s) {
    try {
      file->load(*s);
      return true;
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unreadable: %s\n", e.what());
      return false;
    }
  });
  return true;
}
