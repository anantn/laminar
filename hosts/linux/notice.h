// One desktop notification for the devices waiting for a code.
#pragma once
#include <cstdint>
#include <string>
#include <string_view>
#include <utility>

struct PairNotice {
  uint32_t id = 0;
  std::string token;

  void change(const std::string &device, auto show, auto close) {
    token.clear();
    if (device.empty()) {
      if (id) close(std::exchange(id, 0));
    } else if (auto next = show(id, device + " wants to use this computer", "Type the 4-digit code on its screen.")) {
      id = next;
    }
  }

  void signal(uint32_t which, std::string_view what, std::string_view value, auto open) {
    if (!id || which != id) return;
    if (what == "NotificationClosed") id = 0, token.clear();
    else if (what == "ActivationToken") token = value;
    else if (what == "ActionInvoked" && value == "default") open(std::exchange(token, {}));
  }
};

#ifdef LAMINAR_NOTIFICATIONS
#include <cerrno>
#include <condition_variable>
#include <fcntl.h>
#include <mutex>
#include <sys/wait.h>
#include <systemd/sd-bus.h>
#include <thread>
#include <unistd.h>
#include <vector>

struct PairDesktop {
  static constexpr auto service = "org.freedesktop.Notifications", path = "/org/freedesktop/Notifications",
                        icon = "com.dreambard.laminar";
  std::mutex turn;
  std::condition_variable ready;
  std::string device;
  int seconds = 0;
  bool changed = false;

  static void openViewer(const std::string &token) {
    std::string activation = "XDG_ACTIVATION_TOKEN=" + token;
    std::vector<char *> env;
    for (auto p = environ; *p; ++p) {
      std::string_view var(*p);
      if (!var.starts_with("XDG_ACTIVATION_TOKEN=") && !var.starts_with("PULSE_SOURCE=") &&
          !var.starts_with("LAMINAR_WAYLAND_BESIDE=")) env.push_back(*p);
    }
    if (!token.empty()) env.push_back(activation.data());
    env.push_back(nullptr);
    // A session of its own, even when sharing stops or the terminal closes.
    pid_t child = fork();
    if (!child) {
      close_range(0, ~0u, 0);
      if (open("/dev/null", O_RDWR) != 0 || dup(0) != 1 || dup(0) != 2) _exit(1);
      execle("/usr/bin/setsid", "setsid", "--fork", "/usr/bin/laminar-viewer", "--this-computer", nullptr, env.data());
      _exit(1);
    }
    if (child > 0) while (waitpid(child, nullptr, 0) < 0 && errno == EINTR) {}
  }

  static int received(sd_bus_message *m, void *data, sd_bus_error *) {
    uint32_t id;
    const char *value = "";
    std::string_view what = sd_bus_message_get_member(m);
    if (sd_bus_message_read(m, "u", &id) > 0 &&
        (what == "NotificationClosed" || sd_bus_message_read(m, "s", &value) > 0))
      static_cast<PairNotice *>(data)->signal(id, what, value, openViewer);
    return 0;
  }

  void run() {
    PairNotice notice;
    sd_bus *bus = nullptr;
    for (;;) {
      std::unique_lock lock(turn);
      if (!notice.id) ready.wait(lock, [&] { return changed; });
      if (std::exchange(changed, false)) {
        auto name = device;
        int timeout = seconds * 1000; // Also expires if the host stops.
        lock.unlock();
        if (!bus && !name.empty()) {
          if (sd_bus_open_user(&bus) < 0) continue;
          sd_bus_set_method_call_timeout(bus, 2'000'000);
          sd_bus_match_signal(bus, nullptr, service, path, service, nullptr, received, &notice);
        }
        notice.change(name, [&](uint32_t previous, const std::string &title, const char *body) {
          sd_bus_message *reply = nullptr;
          uint32_t id = 0;
          if (sd_bus_call_method(bus, service, path, service, "Notify", nullptr, &reply, "susssasa{sv}i",
                                 "Laminar", previous, icon, title.c_str(), body, 2, "default", "Open",
                                 1, "desktop-entry", "s", icon, timeout) >= 0)
            sd_bus_message_read(reply, "u", &id);
          sd_bus_message_unref(reply);
          return id;
        }, [&](uint32_t id) {
          sd_bus_call_method(bus, service, path, service, "CloseNotification", nullptr, nullptr, "u", id);
        });
      } else {
        lock.unlock();
        int r = sd_bus_process(bus, nullptr);
        if (!r) r = sd_bus_wait(bus, 100'000);
        if (r < 0) notice = {};
      }
      if (!notice.id) bus = sd_bus_unref(bus);
    }
  }

  static void tell(const std::string &name, int seconds = 0) {
    // Only this thread ever waits for the desktop, including at host shutdown.
    static auto *desk = [] {
      auto *d = new PairDesktop;
      std::thread([d] { d->run(); }).detach();
      return d;
    }();
    std::lock_guard lock(desk->turn);
    desk->device = name;
    desk->seconds = seconds;
    desk->changed = true;
    desk->ready.notify_one();
  }
};
#else
struct PairDesktop {
  static void tell(const std::string &, int = 0) {}
};
#endif
