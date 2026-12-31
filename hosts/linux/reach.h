// How a Linux host is found and lets devices in, for the X11 and the Wayland one.
#pragma once
#include "Live.h"
#include "notice.h"
#include "renew.h"
#include "tray.h"
#include "vault.h"
#include <arpa/inet.h>
#include <atomic>
#include <charconv>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <map>
#include <stdexcept>
#include <string>
#include <string_view>
#include <sys/socket.h>
#include <unistd.h>
#include <utility>

struct Reach {
  // --lan: also this computer's own Ethernet and Wi-Fi addresses (not a container's or
  // VM's virtual ones), same port, same pairing code and lockout. The engine refuses public ones.
  bool lan = false;
  // live_free waits only briefly for a slow save (letIn), which can then end while the
  // program does. So what it uses is never destroyed.
  static inline std::optional<Vault> &file = *new std::optional<Vault>;
  static inline ShareServer *server = nullptr;
  static inline std::mutex &turn = *new std::mutex;
  static inline std::string &viewer = *new std::string, &stats = *new std::string;
  static inline std::atomic<bool> allow{true}, changed{false}, disconnect{false};
  static inline bool noAudio = false;
  static inline std::atomic<bool> watchOnly{false};
  static inline std::atomic<bool> audio{false}, discardAudio{false};
  using Seen = std::map<std::string, time_t>;
  static inline Seen &seen = *new Seen;
  static inline std::jthread &progress = *new std::jthread;

  // The address to listen on, with its port. Without one, --lan is enough: this computer
  // itself, and listen() opens the rest. A home address needs --lan too, and a public one
  // is never taken. `beside`: started by another host, with the address the viewer reached.
  static std::string address(std::string addr, bool lan, bool beside = false) {
    if (addr.empty() && lan) addr = "127.0.0.1";
    if (addr.find(':') == addr.npos) addr += ":8789"; // laminar_live::viewer::PORT
    const auto bare = addr.substr(0, addr.find(':'));
    in_addr ip{};
    if (inet_pton(AF_INET, bare.c_str(), &ip) != 1)
      throw std::runtime_error("Expected an IPv4 address of this computer, or --lan for your home network");
    const uint32_t a = ntohl(ip.s_addr);
    const bool home = a >> 24 == 10 || a >> 20 == 0xac1 || a >> 16 == 0xc0a8;
    if (beside || a >> 24 == 127 || (a & 0xffc00000) == 0x64400000 || (home && lan)) return addr;
    throw std::runtime_error(home ? bare + " is on your home network: add --lan to share there"
                                  : bare + " is a public address: Laminar listens only on this computer, Tailscale and your home network");
  }
  // Until the address is there to listen on, so that a host says it shares only once it can.
  static void wait(const std::string &addr) {
    const auto colon = addr.find(':');
    sockaddr_in at{};
    at.sin_family = AF_INET, at.sin_port = htons(uint16_t(atoi(addr.c_str() + colon + 1)));
    inet_pton(AF_INET, addr.substr(0, colon).c_str(), &at.sin_addr);
    for (bool said = false;; said = true, sleep(1)) {
      int fd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0), on = 1;
      setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on); // as the listener itself
      const bool free = !bind(fd, reinterpret_cast<sockaddr *>(&at), sizeof at);
      if (!free && !said) fprintf(stderr, "Can't listen on %s yet: %s. It starts by itself once it can\n", addr.c_str(), strerror(errno));
      close(fd);
      if (free) return;
    }
  }
  // What viewers call this computer: LAMINAR_NAME, for one whose own name says little,
  // such as a container's.
  static std::string computer() {
    if (auto chosen = getenv("LAMINAR_NAME"); chosen && *chosen) return chosen;
    char name[64] = "";
    gethostname(name, sizeof name - 1);
    return name;
  }
  static bool enabled(const char *suffix) {
    return access((file->file + suffix).c_str(), F_OK) != 0 && errno == ENOENT;
  }
  static void set(std::atomic<bool> &option, const char *suffix, bool on) {
    auto path = file->file + suffix;
    if (on) {
      if (!unlink(path.c_str()) || errno == ENOENT) option = true;
    } else {
      option = false;
      int fd = open(path.c_str(), O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW | O_CLOEXEC, 0600);
      if (fd >= 0) close(fd);
      else if (errno != EEXIST) fprintf(stderr, "%s: off only until restart: %s\n", suffix, strerror(errno));
    }
  }
  // Before live_open.
  void listen(Live *l, const Vault &vault, int page) const {
    live_set_computer(l, computer().c_str());
    if (lan && live_listen_lan(l, 1, nullptr) < 0) throw std::runtime_error("Can't listen on this computer's own networks");
    std::lock_guard lock(turn);
    if (!file) {
      file.emplace(vault);
      allow = enabled(".closed");
      audio = !noAudio && enabled(".muted");
      server = live_share_serve(nullptr, nullptr, [](void *, const char *c) { command(c); });
      if (page >= 0 && page < 65536) {
        if (server) live_share_page(server, l, uint16_t(page));
        else live_page(l, uint16_t(page));
      }
      if (!server) return void(fprintf(stderr, "--pair CODE can't reach this host: another one of yours has the link\n"));
      live_share_follow(server, l);
      seen = Vault::readSeen(vault.file);
      DictationModel model{};
      if (dictation_setup(nullptr, 0, &model) == 1) dictation_setup(nullptr, 1, &model);
    }
    publish();
  }
  static std::string quote(const std::string &name) {
    std::string s = "\"";
    for (unsigned char c : name) if (c >= 32) {
      if (c == '"' || c == '\\') s += '\\';
      s += char(c);
    }
    return s + "\"";
  }
  // live_open can wait all day. Follow a download even then.
  static std::string dictation() {
    static bool following = false;
    static int state;
    DictationModel model{};
    state = dictation_setup(nullptr, 0, &model);
    if (state == 1 && !following) {
      progress = std::jthread([](std::stop_token stop) {
        for (;;) {
          std::this_thread::sleep_for(std::chrono::milliseconds(500));
          std::lock_guard lock(turn);
          if (stop.stop_requested()) return;
          if (state == 1) publish();
          if (state != 1) return void(following = false);
        }
      });
      following = true;
    }
    const char *names[] = {"off", "downloading", "ready", "failed"};
    return "{\"state\":" + quote(state >= 0 && state <= 3 ? names[state] : "failed") +
           ",\"have\":" + std::to_string(model.have) + ",\"total\":" + std::to_string(model.total) +
           ",\"why\":" + quote(reinterpret_cast<const char *>(model.why)) + "}";
  }
  // Under turn. The file is replaced in one piece, including by --remove-viewer.
  static void publish(bool saveSeen = false) try {
    if (!server) return;
    auto model = dictation();
    Settings s{};
    file->load(s);
    char names[8192];
    if (live_viewers(&s, names) != 1) return;
    std::string devices, watching;
    Seen kept;
    for (std::string_view rows(names); rows.size() >= 18;) {
      auto n = rows.find('\n');
      if (n == rows.npos || n < 18) break;
      std::string id(rows.substr(0, 16)), name(rows.substr(18, n - 18));
      bool live = id == viewer;
      if (live) watching = name.substr(0, name.find(" (added by "));
      std::string with;
      char added[8192];
      if (live_viewer_added(&s, id.c_str(), added) == 1) {
        for (std::string_view rest(added); !rest.empty();) {
          auto line = rest.find('\n');
          if (line == rest.npos) break;
          if (!with.empty()) with += ",";
          with += quote(std::string(rest.substr(0, line)));
          rest.remove_prefix(line + 1);
        }
      }
      if (!devices.empty()) devices += ",";
      devices += "{\"id\":" + quote(id) + ",\"name\":" + quote(name);
      if (auto last = seen.find(id); last != seen.end()) {
        devices += ",\"last_seen\":" + std::to_string(last->second);
        kept.insert(*last);
      }
      devices += ",\"added\":[" + with + "],\"live\":" + (live ? "true" : "false") + "}";
      rows.remove_prefix(n + 1);
    }
    if (saveSeen || kept.size() != seen.size()) {
      seen = std::move(kept);
      std::string times;
      for (auto &[id, when] : seen) times += id + " " + std::to_string(when) + "\n";
      Vault::replace(file->file + ".seen", times.data(), times.size());
    }
    const bool limited = watchOnly;
    const bool controlling = !watching.empty() && file->control && !limited;
    auto json = "{\"name\":" + quote(computer()) + ",\"allow_pairing\":" + (allow ? "true" : "false") +
                ",\"login_possible\":" + (file->control ? "true" : "false") +
                ",\"controlling\":" + (controlling ? "true" : "false") +
                (limited ? ",\"watch_only\":true" : "") +
                ",\"audio\":" + (audio ? "true" : "false") + (noAudio ? ",\"no_audio\":true" : "") + ",\"dictation\":" + model +
                ",\"devices\":[" + devices + "],\"state\":" +
                (watching.empty() ? "\"ready\"" : "\"streaming\",\"stats\":" + quote(stats) + ",\"viewer\":" + quote(watching)) + "}";
    live_share_publish(server, json.c_str());
    Tray::show(watching, controlling);
  } catch (const std::exception &e) { fprintf(stderr, "Pairings unchanged: %s\n", e.what()); }
  // The core has already read the command and written it back as compact JSON.
  static void command(std::string_view c) try {
    // Saving can take long, and the session's thread needs `turn`. So not under it.
    if (auto at = c.find("\"id\":\""); at != c.npos && c.find("\"cmd\":\"remove\"") != c.npos) {
      if (c.find('"', at + 6) != at + 22) return;
      auto id = std::string(c.substr(at + 6, 16));
      auto one = file->lock();
      Settings s{};
      file->load(s);
      if (file->remove(s, id.c_str(), c.find("\"only\":true") != c.npos)) changed = true;
    }
    std::lock_guard lock(turn);
    if (c.find("\"cmd\":\"disconnect\"") != c.npos) {
      if (!viewer.empty()) disconnect = true;
    } else if (c.find("\"cmd\":\"allow_pairing\"") != c.npos) {
      set(allow, ".closed", c.find("\"on\":true") != c.npos);
      if (!allow) PairDesktop::tell({});
    } else if (c.find("\"cmd\":\"audio\"") != c.npos) {
      if (!noAudio) {
        set(audio, ".muted", c.find("\"on\":true") != c.npos);
        if (!audio) discardAudio = true;
      }
    } else if (c.find("\"cmd\":\"dictation\"") != c.npos) {
      DictationModel model{};
      constexpr std::string_view key = "\"action\":";
      if (auto at = c.find(key); at != c.npos) dictation_setup(nullptr, atoi(c.data() + at + key.size()), &model);
    }
    publish();
  } catch (const std::exception &e) { fprintf(stderr, "Pairings unchanged: %s\n", e.what()); }
  // live_settle_pairings puts the connected viewer first.
  static void streaming(const Settings *s) {
    if (!server) return;
    std::lock_guard lock(turn);
    char names[8192]{};
    if (s && live_viewers(s, names) == 1 && *names) viewer.assign(names, 16);
    if (!viewer.empty()) seen[viewer] = std::time(nullptr);
    if (!s) viewer.clear();
    stats = s ? std::to_string(s->width) + "×" + std::to_string(s->height) : "";
    disconnect = false;
    publish(true);
  }
  static bool running(Live *live) {
    if (disconnect) return live_end(live, 2), false;
    // --remove-viewer runs in another process. Check even while waiting for a lost link.
    static std::chrono::steady_clock::time_point next;
    auto now = std::chrono::steady_clock::now();
    if (file && (changed || now >= next)) try {
      changed = false;
      next = now + std::chrono::seconds(1);
      Settings s{};
      file->load(s);
      if (live_pairings(live, &s) == 0) return live_end(live, 3), false;
    } catch (const std::exception &e) { fprintf(stderr, "Pairings unchanged: %s\n", e.what()); }
    return true;
  }
  // With the pairings read from file.
  void announce(Live *l, const Settings &s) const {
    if (static bool found = false; lan && !std::exchange(found, true)) live_announce(l, &s);
  }
  // The terminal lists all devices. The notification follows the newest one.
  static int asked(std::string_view all, const char *program) {
    if (!allow) return 0;
    static std::string last;
    std::string names, device;
    constexpr std::string_view key = "\"name\":\"";
    for (size_t at = 0; (at = all.find(key, at)) != all.npos;) {
      auto end = all.find('"', at += key.size());
      if (end == all.npos) break;
      device = all.substr(at, end - at);
      if (!names.empty()) names += ", ";
      names += device;
    }
    int seconds = 0;
    constexpr std::string_view left = "\"seconds\":";
    if (auto at = all.rfind(left); at != all.npos)
      std::from_chars(all.data() + at + left.size(), all.data() + all.size(), seconds);
    PairDesktop::tell(device, seconds);
    if (names.size() && names != last)
      fprintf(stderr, "%s shows a 4-digit code. To let it in: %s --pair CODE\n", names.c_str(), program);
    last = names;
    Renew::asked(names.empty() ? 0 : seconds);
    return 1;
  }
  // A paired device lets a new one in: onto the list on file, and only then yes.
  // On the engine's own thread, which this may hold up, but not a session: so not under `turn`.
  static int letIn(const char *added) {
    std::optional<Vault> list;
    {
      std::lock_guard lock(turn);
      // Who may only watch lets nobody in. A code typed here does.
      if (!file || !allow || (!file->control && !live_added_by_code(added))) return 0;
      list.emplace(*file);
    }
    try {
      {
        auto one = list->lock();
        Settings onFile{};
        list->load(onFile);
        if (live_add_viewer(&onFile, added) != 1) return 0;
        list->save(onFile);
      }
      std::lock_guard lock(turn);
      publish();
      return 1;
    } catch (const std::exception &e) {
      fprintf(stderr, "A new device wasn't saved: %s\n", e.what());
      return -1;
    }
  }
  // --list-viewers and --remove-viewer ID.
  static int viewers(const Vault &vault, Settings &s, const char *remove) {
    if (remove && !vault.remove(s, remove)) return 1;
    char names[8192];
    if (live_viewers(&s, names) != 1) return 1;
    fputs(names, stdout);
    return 0;
  }
};
