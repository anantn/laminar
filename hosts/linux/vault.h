// Per private X display and listener. Retain the identity after the last removal.
#pragma once
#include "Live.h"
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <stdexcept>
#include <string>
#include <sys/stat.h>
#include <unistd.h>

struct Vault {
  std::string file;
  Vault(std::string display, std::string address) {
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
  void load(Settings &s) const {
    int fd = open(file.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0 && errno == ENOENT) return;
    struct stat st{};
    bool ok = fd >= 0 && !fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == geteuid() &&
              !(st.st_mode & 077) && st.st_size > 0 && size_t(st.st_size) <= sizeof(s.saved) &&
              read(fd, s.saved, st.st_size) == st.st_size;
    if (fd >= 0) close(fd);
    if (!ok) throw std::runtime_error("Cannot read private host vault");
    s.length = st.st_size;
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
  }
};
