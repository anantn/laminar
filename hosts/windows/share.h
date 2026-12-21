#pragma once
// The host's end of the share link (core/live/src/share.rs): with --share, the
// Laminar app's This PC page reads sharing state from a named pipe only this
// user can open, and sends commands back. Pairing codes and word comparisons
// then show in the app instead of the console.
#include <windows.h>
#include <atomic>
#include <condition_variable>
#include <ctime>
#include <fstream>
#include <functional>
#include <mutex>
#include <map>
#include <set>
#include <string>
#include <thread>
#include "Live.h"

namespace share {

inline std::string quote(const std::string &s) {
  std::string out = "\"";
  for (unsigned char c : s) {
    if (c == '"' || c == '\\') out += '\\', out += char(c);
    else if (c < 0x20) {
      char b[8];
      snprintf(b, sizeof b, "\\u%04x", c);
      out += b;
    } else out += char(c);
  }
  return out + "\"";
}

// The value of "key" in a flat JSON command, as text ("" when absent).
inline std::string field(const std::string &json, const char *key) {
  auto k = std::string("\"") + key + "\":";
  auto at = json.find(k);
  if (at == std::string::npos) return "";
  at += k.size();
  if (json[at] == '"') {
    auto end = json.find('"', at + 1);
    return end == std::string::npos ? "" : json.substr(at + 1, end - at - 1);
  }
  auto end = json.find_first_of(",}", at);
  return json.substr(at, end - at);
}

struct State {
  std::mutex m;
  std::condition_variable changed;
  ShareServer *server = nullptr;
  std::string name, state = "ready", viewer, stats, code, words, devices = "[]";
  ULONGLONG codeUntil = 0;
  bool allow = true, controlling = false;
  std::atomic<bool> audio{false}; // viewers hear this PC: the app's switch, also during a session
  int compared = -1;                  // -1 waiting, 0 refused, 1 approved
  std::map<std::string, bool> removals; // true: those it let in stay
  // Nobody is connected, so this thread takes them off the list on file at
  // once. During a session its loop does.
  bool waiting = false;
  ULONGLONG retry = 0; // the list couldn't be written: not again before this
  std::function<void()> removeNow;
  std::atomic<bool> disconnect{false};
  // Steam's speaker-to-microphone cable is there, so viewers can speak here.
  // Set by the main loop; the app's "install" command checks again after
  // running laminar-host.exe --install-mic elevated.
  std::atomic<bool> mic{false};
  std::function<bool()> micCheck;
  // Without the display driver viewers get this PC's own screen, and without the
  // controller driver no game sees their controller. Both are known at the start.
  std::atomic<bool> display{false}, pads{false};
  // Windows Firewall lets this network's devices in: 1 yes, 0 no, -1 not asked,
  // as when only Tailscale is used, which brings its own rule.
  std::atomic<int> firewall{-1};
  std::function<int()> firewallCheck;

  static std::string step(const char *id, const char *title, bool done, bool optional) {
    return std::string("{\"id\":\"") + id + "\",\"title\":\"" + title + "\",\"done\":" + (done ? "true" : "false") +
           ",\"optional\":" + (optional ? "true" : "false") + "}";
  }
  // Going through every firewall rule takes a moment, so it has a thread of its
  // own. While nobody is connected it looks again: every 10 s while it is shut, and
  // every minute after that, as another network can have other rules.
  void watchFirewall() {
    std::thread([this] {
      for (bool idle = true;; Sleep(firewall == 1 ? 60000 : 10000)) {
        if (firewall >= 0) {
          std::lock_guard l(m);
          idle = waiting;
        }
        if (idle)
          if (int now = firewallCheck(); now != firewall) {
            firewall = now;
            publish();
          }
      }
    }).detach();
  }

  bool allowed() {
    std::lock_guard l(m);
    return allow;
  }
  // Optional dictation's model (docs/dictation.md), as dictation_setup says.
  static std::string dictation() {
    DictationModel model{};
    int32_t state = dictation_setup(nullptr, 0, &model);
    const char *names[] = {"off", "downloading", "ready", "failed"};
    std::string why(reinterpret_cast<const char *>(model.why),
                    strnlen(reinterpret_cast<const char *>(model.why), sizeof model.why));
    return std::string("{\"state\":") + quote(state >= 0 && state <= 3 ? names[state] : "failed") +
           ",\"have\":" + std::to_string(model.have) + ",\"total\":" + std::to_string(model.total) +
           ",\"why\":" + quote(why) + "}";
  }
  std::atomic<bool> following{false};
  // One thread publishes a download's progress until it ends.
  void follow() {
    if (following.exchange(true)) return;
    std::thread([this] {
      DictationModel m{};
      do {
        while (dictation_setup(nullptr, 0, &m) == 1) {
          Sleep(500);
          publish();
        }
        following = false;
        publish();
        // Turned on again just now, by a command that still saw this one.
      } while (dictation_setup(nullptr, 0, &m) == 1 && !following.exchange(true));
    }).detach();
  }
  // A download that the last host didn't finish goes on where it stopped.
  void resume() {
    DictationModel m{};
    if (dictation_setup(nullptr, 0, &m) != 1) return;
    dictation_setup(nullptr, 1, &m);
    follow();
  }

  void publish() {
    if (!server) return;
    std::string json;
    {
      std::lock_guard l(m);
      auto now = GetTickCount64();
      bool showing = !code.empty() && codeUntil > now;
      json = "{\"state\":" + quote(state) + ",\"name\":" + quote(name) +
             (viewer.empty() ? "" : ",\"viewer\":" + quote(viewer)) +
             ",\"controlling\":" + (controlling ? "true" : "false") + ",\"stats\":" + quote(stats) +
             ",\"code\":" + quote(showing ? code : "") +
             ",\"code_seconds\":" + std::to_string(showing ? (codeUntil - now + 999) / 1000 : 0) +
             ",\"words\":" + quote(words) + ",\"allow_pairing\":" + (allow ? "true" : "false") +
             ",\"audio\":" + (audio ? "true" : "false") + ",\"devices\":" + devices +
             // What sharing needs here, in order.
             ",\"steps\":[" +
             (firewall < 0 ? "" : step("firewall", "Windows Firewall", firewall == 1, false) + ",") +
             step("mic", "Virtual microphone", mic, true) + "," +
             step("pads", "Virtual controllers", pads, true) + "," +
             step("display", "Virtual display", display, true) + "],\"dictation\":" + dictation() + "}";
    }
    live_share_publish(server, json.c_str());
  }

  // When each device was last here, in the folder the app starts the host in.
  std::map<std::string, long long> seen;
  std::set<std::string> here; // those with us now
  static constexpr const char *seenFile = "last-seen.txt";

  // "id  name" lines from live_viewers, less removals pending.
  void list(const Settings &s, const std::string &live) {
    Settings copy = s;
    char names[2048] = {};
    std::string out = "[";
    if (live_viewers(&copy, names) == 1) {
      std::lock_guard l(m);
      if (seen.empty() && server) {
        std::ifstream file(seenFile);
        long long when;
        for (std::string id; file >> id >> when;) seen[id] = when;
      }
      bool news = false;
      for (const char *line = names; *line;) {
        const char *end = strchr(line, '\n');
        std::string row(line, end ? end - line : strlen(line));
        line = end ? end + 1 : line + row.size();
        if (row.size() < 18 || removals.count(row.substr(0, 16))) continue;
        auto id = row.substr(0, 16), who = row.substr(18);
        bool now = who == live && !live.empty();
        if (now ? here.insert(id).second : here.erase(id) > 0) {
          seen[id] = std::time(nullptr);
          news = true;
        }
        auto last = seen.find(id);
        // The devices it let in, which go with it when it is removed.
        char added[2048] = {};
        std::string with;
        if (live_viewer_added(&copy, id.c_str(), added) == 1)
          for (const char *at = added; *at;) {
            const char *stop = strchr(at, '\n');
            std::string one(at, stop ? stop - at : strlen(at));
            at = stop ? stop + 1 : at + one.size();
            with += (with.empty() ? "" : ",") + quote(one);
          }
        out += std::string(out.size() > 1 ? "," : "") + "{\"id\":" + quote(id) + ",\"name\":" + quote(who) +
               (with.empty() ? "" : ",\"added\":[" + with + "]") +
               (last == seen.end() ? "" : ",\"last_seen\":" + std::to_string(last->second)) +
               ",\"live\":" + (now ? "true" : "false") + "}";
      }
      if (news && server) {
        std::ofstream file(seenFile);
        for (auto &[id, when] : seen) file << id << ' ' << when << '\n';
      }
    }
    {
      std::lock_guard l(m);
      devices = out + "]";
    }
    publish();
  }

  void command(const std::string &c) {
    auto cmd = field(c, "cmd");
    bool now = false;
    {
      std::lock_guard l(m);
      if (cmd == "allow_pairing") {
        allow = field(c, "on") == "true";
        if (!allow) code.clear(), compared = 0;
      } else if (cmd == "compare") compared = field(c, "approved") == "true";
      else if (cmd == "remove") removals[field(c, "id")] = field(c, "only") == "true", now = waiting;
      else if (cmd == "disconnect") disconnect = true;
      else if (cmd == "audio") audio = field(c, "on") == "true";
    }
    if (now && removeNow) removeNow();
    if (cmd == "install" && field(c, "id") == "mic" && micCheck) mic = micCheck();
    if (cmd == "install" && field(c, "id") == "firewall" && firewallCheck) firewall = firewallCheck();
    if (cmd == "dictation") {
      // Turning it on downloads the model in the background; while it does,
      // the page's progress moves twice a second.
      DictationModel model{};
      dictation_setup(nullptr, std::atoi(field(c, "action").c_str()), &model);
      follow();
    }
    changed.notify_all();
    if (cmd == "stop") {
      // The guard restores displays and windows when the host exits.
      ExitProcess(0);
    }
    publish();
  }

  // Pairing events from live_pairing, shown in the app.
  int32_t pairing(int32_t event, const char *text, uint32_t seconds) {
    std::unique_lock l(m);
    if (event == 0) {
      code.clear();
      words.clear();
      l.unlock();
      publish();
      return 1;
    }
    if (!allow) return 0;
    if (event == 1 || event == 3) {
      code = event == 1 ? text : "";
      codeUntil = GetTickCount64() + seconds * 1000ull;
      l.unlock();
      publish();
      return 1;
    }
    if (event == 2) {
      words = text;
      compared = -1;
      l.unlock();
      publish();
      l.lock();
      changed.wait_for(l, std::chrono::seconds(seconds), [&] { return compared >= 0; });
      bool ok = compared == 1;
      words.clear();
      l.unlock();
      publish();
      return ok;
    }
    return 1;
  }
};

inline State &state() {
  static State s;
  return s;
}

// LAMINAR_SHARE_SOCK picks another pipe (test profiles).
inline bool serve(const Live *live, bool audio, int page) {
  auto &s = state();
  s.name = live_computer(live);
  s.audio = audio;
  char path[512] = {};
  GetEnvironmentVariableA("LAMINAR_SHARE_SOCK", path, sizeof path);
  s.server = live_share_serve(path, nullptr, [](void *, const char *c) { state().command(c); });
  if (!s.server) return false;
  // Where viewers can reach this PC, added to every status by the core.
  live_share_follow(s.server, live);
  if (page >= 0 && page < 65536) live_share_page(s.server, live, uint16_t(page));
  s.publish();
  s.resume();
  return true;
}

} // namespace share
