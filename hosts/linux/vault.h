// Per private X display and listener. Retain the identity after the last removal.
#pragma once
#include "Live.h"
#include "note.h"
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#include <mutex>
#include <thread>

struct Vault {
  std::string file;
  // A separate removal command can't know whether the sharing host allows control.
  const bool control;
  // live_open may wait all day. Watch the switch independently, always
  // reloading the last committed vault, including after a removal.
  void syncLogin() const {
    static std::mutex turn;
    std::lock_guard guard(turn);
    Settings saved{};
    // For a moment it can be unreadable. The devices stay then.
    try { load(saved); } catch (...) { return; }
    char names[16384];
    live_login_sync(&saved, control, names, sizeof names);
  }
  void watchLogin() {
    syncLogin();
    std::thread([copy = *this] {
      for (;;) {
        sleep(1);
        if (access("/var/lib/laminar/login/linux.json", F_OK) == 0) copy.syncLogin();
      }
    }).detach();
  }
  Vault(std::string display, std::string address, bool control) : control(control) {
    auto home = getenv("HOME");
    if (!home || *home != '/' || display.find('/') != std::string::npos ||
        address.find('/') != std::string::npos)
      throw std::runtime_error("Expected an absolute HOME and local display");
    auto dir = std::string(home) + "/.laminar";
    struct stat st{};
    if ((mkdir(dir.c_str(), 0700) && errno != EEXIST) || lstat(dir.c_str(), &st) ||
        !S_ISDIR(st.st_mode) || st.st_uid != geteuid() || (st.st_mode & 077))
      throw std::runtime_error("Expected private ~/.laminar directory");
    file = dir + "/host-" + display + "-" + address;
  }
  // Held from reading the list to writing it: --remove-viewer is a process of its own.
  struct Lock {
    int fd;
    explicit Lock(const std::string &file) : fd(open((file + ".lock").c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600)) {
      while (fd >= 0 && flock(fd, LOCK_EX) && errno == EINTR) {}
      if (fd < 0) note("The list of paired devices has no lock: %s\n", strerror(errno));
    }
    Lock(const Lock &) = delete;
    ~Lock() { if (fd >= 0) close(fd); }
  };
  Lock lock() const { return Lock(file); }
  // --remove-viewer: the list without that device, and a line in laminar.log.
  bool remove(Settings &s, const char *id) const {
    std::unique_ptr<Live, decltype(&live_free)> l(live_new(1), live_free);
    live_reports(l.get(), file.substr(0, file.rfind('/')).c_str());
    if (live_remove_viewer(&s, id) != 1) return false;
    save(s);
    return true;
  }
  void load(Settings &s) const {
    int fd = open(file.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0 && errno == ENOENT) return;
    struct stat st{};
    Settings now = s; // a file that is no list changes nothing
    char names[8192];
    bool ok = fd >= 0 && !fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == geteuid() &&
              !(st.st_mode & 077) && st.st_size > 0 && size_t(st.st_size) <= sizeof(now.saved) &&
              read(fd, now.saved, now.length = st.st_size) == st.st_size && live_viewers(&now, names) == 1;
    if (fd >= 0) close(fd);
    if (!ok) throw std::runtime_error("Cannot read private host vault");
    s = now;
  }
  // Before a wait: the list on file, or the one from before while that can't be read.
  void refresh(Settings &s) const try {
    load(s);
  } catch (const std::exception &e) {
    fprintf(stderr, "Pairings unchanged: %s\n", e.what());
  }
  void save(const Settings &s) const {
    auto tmp = file + ".XXXXXX";
    int fd = mkstemp(tmp.data());
    if (fd < 0) throw std::runtime_error("Cannot create host vault");
    bool ok = write(fd, s.saved, s.length) == ssize_t(s.length) && !fsync(fd);
    if (close(fd) || !ok || rename(tmp.c_str(), file.c_str())) {
      unlink(tmp.c_str());
      throw std::runtime_error("Cannot save host vault");
    }
    syncLogin();
  }
};
