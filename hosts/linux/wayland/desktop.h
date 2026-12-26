// Short requests on their own connections, always from a worker.
#pragma once
#include <sys/un.h>
#include <systemd/sd-bus.h>

struct Desktop {
  static std::string hyprland(const std::string &code) { return request("/repl " + code); }
  static std::string request(const std::string &request) {
    auto runtime = getenv("XDG_RUNTIME_DIR");
    if (!runtime) return {};
    auto path = std::string(runtime) + "/hypr/" + getenv("HYPRLAND_INSTANCE_SIGNATURE") + "/.socket.sock";
    sockaddr_un at{};
    at.sun_family = AF_UNIX;
    if (path.size() >= sizeof at.sun_path) return {};
    strcpy(at.sun_path, path.c_str());
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) return {};
    timeval limit{1, 0};
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof limit);
    std::string reply;
    if (!connect(fd, reinterpret_cast<sockaddr *>(&at), sizeof at) && send(fd, request.data(), request.size(), MSG_NOSIGNAL) == ssize_t(request.size())) {
      char buf[4096];
      for (ssize_t n; reply.size() < 1024*1024 && (n = read(fd, buf, sizeof buf)) > 0;) reply.append(buf, n);
    }
    close(fd);
    return reply;
  }

  static std::string kwin(const std::string &code) {
    sd_bus *bus = nullptr;
    if (sd_bus_open_user(&bus) < 0) return {};
    std::unique_ptr<sd_bus, decltype(&sd_bus_flush_close_unref)> own(bus, sd_bus_flush_close_unref);
    const char *me = nullptr;
    if (sd_bus_get_unique_name(bus, &me) < 0) return {};
    std::string reply;
    sd_bus_add_object(bus, nullptr, "/windows", [](sd_bus_message *m, void *p, sd_bus_error *) {
      const char *rows = nullptr;
      if (sd_bus_message_read(m, "s", &rows) <= 0) return 0;
      *static_cast<std::string *>(p) = rows;
      return sd_bus_reply_method_return(m, "");
    }, &reply);
    auto script = std::string("function report(s){ callDBus('") + me + "','/windows','in.laminar.Windows','List',s); }\n" + code;
    char file[] = "/tmp/laminar-XXXXXX.js";
    int fd = mkostemps(file, 3, O_CLOEXEC);
    if (fd < 0) return {};
    bool ok = write(fd, script.data(), script.size()) == ssize_t(script.size());
    close(fd);
    constexpr auto service = "org.kde.KWin", scripting = "org.kde.kwin.Scripting";
    sd_bus_message *answer = nullptr;
    int number = -1;
    sd_bus_set_method_call_timeout(bus, 1'000'000);
    if (ok && sd_bus_call_method(bus, service, "/Scripting", scripting, "loadScript", nullptr, &answer, "ss", file, file) >= 0)
      sd_bus_message_read(answer, "i", &number);
    sd_bus_message_unref(answer);
    if (number >= 0) {
      auto path = "/Scripting/Script" + std::to_string(number);
      if (sd_bus_call_method(bus, service, path.c_str(), "org.kde.kwin.Script", "run", nullptr, nullptr, "") >= 0) {
        auto end = live_clock() + 1'000'000'000;
        while (reply.empty() && live_clock() < end)
          if (sd_bus_process(bus, nullptr) <= 0 && sd_bus_wait(bus, 100'000) < 0) break;
      }
      sd_bus_call_method(bus, service, "/Scripting", scripting, "unloadScript", nullptr, nullptr, "s", file);
    }
    unlink(file);
    return reply;
  }
};
