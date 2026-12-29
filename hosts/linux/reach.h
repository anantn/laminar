// How a Linux host is found and lets devices in, for the X11 and the Wayland one.
#pragma once
#include "Live.h"
#include "vault.h"
#include <arpa/inet.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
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
  static inline const Vault *file = nullptr;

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
  // Before live_open.
  void listen(Live *l, const Vault &vault) const {
    live_set_computer(l, computer().c_str());
    if (lan && live_listen_lan(l, 1, nullptr) < 0) throw std::runtime_error("Can't listen on this computer's own networks");
    // `--pair 1234` reaches this host here. Only this user can.
    file = &vault;
    if (static bool started = false; std::exchange(started, true)) return;
    auto server = live_share_serve(nullptr, nullptr, [](void *, const char *) {});
    if (!server) return void(fprintf(stderr, "--pair CODE can't reach this host: another one of yours has the link\n"));
    live_share_follow(server, l);
    live_share_publish(server, R"({"state":"ready"})");
  }
  // With the pairings read from file.
  void announce(Live *l, const Settings &s) const {
    if (static bool found = false; lan && !std::exchange(found, true)) live_announce(l, &s);
  }
  // The new devices that show a code, as JSON. The name is all it takes from it.
  static void asked(std::string_view all, const char *program) {
    static std::string last;
    std::string names;
    constexpr std::string_view key = "\"name\":\"";
    for (size_t at = 0; (at = all.find(key, at)) != all.npos;) {
      auto end = all.find('"', at += key.size());
      if (end == all.npos) break;
      names += (names.empty() ? "" : ", ") + std::string(all.substr(at, end - at));
    }
    if (names.size() && names != last)
      fprintf(stderr, "%s shows a 4-digit code. To let it in: %s --pair CODE\n", names.c_str(), program);
    last = names;
  }
  // A paired device lets a new one in: onto the list on file, and only then yes.
  static int letIn(const char *added) {
    if (!file) return 0;
    try {
      auto one = file->lock();
      Settings onFile{};
      file->load(onFile);
      if (live_add_viewer(&onFile, added) != 1) return 0;
      file->save(onFile);
      return 1;
    } catch (const std::exception &e) {
      fprintf(stderr, "A new device wasn't saved: %s\n", e.what());
      return -1;
    }
  }
  // --list-viewers and --remove-viewer ID.
  static int viewers(const Vault &vault, Settings &s, const char *remove) {
    if (remove) {
      if (live_remove_viewer(&s, remove) != 1) return 1;
      vault.save(s);
    }
    char names[8192];
    if (live_viewers(&s, names) != 1) return 1;
    fputs(names, stdout);
    return 0;
  }
};
