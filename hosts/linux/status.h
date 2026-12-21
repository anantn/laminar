// The host's status line: the same state words as every Laminar surface, with
// a ● in the state's colour when stderr is a terminal.
#include <chrono>
#include <string>
#include <unistd.h>

enum class State { Ready, Streaming, Adapting, Lost };

inline void say(State s, const std::string &line) {
  static const char *word[] = {"ready", "streaming", "adapting", "lost"};
  static const char *rgb[] = {"147;163;194", "62;230;218", "245;185;74", "255;122;107"}; // haze flow amber coral
  auto i = int(s);
  if (isatty(2)) fprintf(stderr, "\033[38;2;%sm●\033[0m %s \033[38;2;%sm%s\033[0m", rgb[i], line.c_str(), rgb[i], word[i]);
  else fprintf(stderr, "● %s %s", line.c_str(), word[i]);
}
inline void say(State s, const std::string &line, const std::string &detail) {
  say(s, line);
  fprintf(stderr, " · %s\n", detail.c_str());
}

// Reports a lasting change in the bitrate ceiling (link or content), at most every two seconds.
struct Rate {
  size_t shown = 0;
  bool adapting = false;
  std::chrono::steady_clock::time_point at{};
  static std::string mbps(size_t bps) { return std::to_string((bps + 500000) / 1000000) + " Mb/s"; }
  void update(size_t bps) {
    auto now = std::chrono::steady_clock::now();
    if (!shown) shown = bps, at = now + std::chrono::seconds(3); // let the first estimate settle
    if (now - at < std::chrono::seconds(2)) return;
    if (bps * 4 < shown * 3) {
      say(State::Adapting, "viewer", mbps(shown) + " → " + mbps(bps));
      adapting = true;
    } else if (bps * 3 > shown * 4 || (adapting && bps >= shown)) {
      say(State::Streaming, "viewer", "up to " + mbps(bps));
      adapting = false;
    } else
      return;
    shown = bps, at = now;
  }
};
