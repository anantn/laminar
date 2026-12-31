// Per account and port. Retain the identity after the last removal.
#pragma once
#include "Live.h"
#include "note.h"
#include <algorithm>
#include <arpa/inet.h>
#include <atomic>
#include <charconv>
#include <filesystem>
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fcntl.h>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <set>
#include <stdexcept>
#include <string>
#include <string_view>
#include <sys/file.h>
#include <sys/stat.h>
#include <thread>
#include <tuple>
#include <unistd.h>

struct Vault {
  std::string dir, port, file, screen;
  // A separate viewer command can't know whether the sharing host allows control.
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
    dir = std::string(home) + "/.laminar";
    struct stat st{};
    if ((mkdir(dir.c_str(), 0700) && errno != EEXIST) || lstat(dir.c_str(), &st) ||
        !S_ISDIR(st.st_mode) || st.st_uid != geteuid() || (st.st_mode & 077))
      throw std::runtime_error("Expected private ~/.laminar directory");
    auto at = address.rfind(':') + 1;
    unsigned short number;
    auto [end, ec] = std::from_chars(address.data() + at, address.data() + address.size(), number);
    if (!at || ec != std::errc{} || end != address.data() + address.size()) throw std::runtime_error("Expected a port");
    port = std::to_string(number);
    file = dir + "/host-" + port;
    screen = file + "-" + display + ".screen";
  }
  // Held from reading the list to writing it: --remove-viewer is a process of its own.
  struct Lock {
    int fd;
    explicit Lock(const std::string &file) : fd(open((file + ".lock").c_str(), O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, 0600)) {
      while (fd >= 0) {
        if (!flock(fd, LOCK_EX)) return;
        if (errno != EINTR) { close(fd); break; }
      }
      throw std::runtime_error("Cannot lock the list of paired devices");
    }
    Lock(const Lock &) = delete;
    ~Lock() { if (fd >= 0) close(fd); }
  };
  // For every change. It throws without the lock: the change could undo one that another
  // program has just saved, or be undone, and yet both would seem done.
  Lock lock() const { return Lock(file); }
  // For what may only read, which needs no lock, as the file is replaced in one piece. So
  // a device that is paired already still gets in when the lock can't be taken.
  std::optional<Lock> tryLock() const try {
    return std::optional<Lock>(std::in_place, file);
  } catch (const std::exception &) {
    static std::atomic<bool> told = false;
    if (!told.exchange(true)) warn("The list of paired devices has no lock, so it stays as it is: " + std::string(strerror(errno)));
    return {};
  }
  static void needs(const std::optional<Lock> &held) {
    if (!held) throw std::runtime_error("Cannot lock the list of paired devices");
  }
  static std::optional<std::string> contents(const std::string &path, struct stat *list = nullptr) {
    int fd = open(path.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0 && errno == ENOENT) return {};
    struct stat st{};
    char buf[sizeof(Settings::saved)];
    bool ok = fd >= 0 && !fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == geteuid() &&
              (!list || (!(st.st_mode & 077) && st.st_size > 0)) && size_t(st.st_size) <= sizeof buf &&
              read(fd, buf, st.st_size) == st.st_size;
    if (fd >= 0) close(fd);
    if (!ok) throw std::runtime_error("Cannot read private host vault or its settings");
    if (list) *list = st;
    return std::string(buf, st.st_size);
  }
  using Ids = std::set<std::string>;
  static Ids ids(const Settings &s) {
    char names[8192];
    if (live_viewers(&s, names) != 1) throw std::runtime_error("Cannot read paired devices");
    Ids result;
    for (std::string_view rows(names); !rows.empty();) {
      auto end = rows.find('\n');
      if (end == rows.npos || end < 18 || rows.substr(16, 2) != "  ") throw std::runtime_error("Invalid paired device");
      result.emplace(rows.substr(0, 16));
      rows.remove_prefix(end + 1);
    }
    return result;
  }
  static Ids readList(const std::string &path, Settings &s, timespec *modified = nullptr) {
    struct stat st{};
    auto data = contents(path, &st);
    if (modified) *modified = st.st_mtim;
    if (!data) return {};
    Settings now = s;
    memcpy(now.saved, data->data(), now.length = data->size());
    auto devices = ids(now);
    s = now;
    return devices;
  }
  void load(Settings &s) const { readList(file, s); }
  static std::map<std::string, time_t> readSeen(const std::string &path) {
    std::string data;
    try { data = contents(path + ".seen").value_or(""); } catch (...) { return {}; }
    std::map<std::string, time_t> times;
    for (std::string_view rows(data); !rows.empty();) {
      auto n = rows.find('\n');
      if (n == rows.npos || n < 18 || rows[16] != ' ') return {};
      auto id = rows.substr(0, 16);
      time_t when;
      auto end = rows.data() + n;
      auto [p, ec] = std::from_chars(rows.data() + 17, end, when);
      if (ec != std::errc{} || p != end || when <= 0 || id.find_first_not_of("0123456789abcdef") != id.npos ||
          !times.emplace(id, when).second) return {};
      rows.remove_prefix(n + 1);
    }
    return times;
  }
  static void warn(const std::string &message) {
    fprintf(stderr, "%s\n", message.c_str());
    note("%s", message.c_str());
  }
  bool legacy(const std::string &name) const {
    in_addr ip{};
    auto dash = name.rfind('-');
    return name.starts_with("host-") && dash > 4 && name.ends_with(":" + port) &&
           name.find_first_of("/\n\0", 0, 3) == name.npos &&
           inet_pton(AF_INET, name.substr(dash + 1, name.rfind(':') - dash - 1).c_str(), &ip) == 1;
  }
  std::pair<std::string, std::string> source() const {
    auto data = contents(file + ".origin");
    if (!data) return {};
    auto name = data->substr(0, data->find('\n'));
    if (!legacy(name)) throw std::runtime_error("Invalid pairing source");
    return {name, *data};
  }
  std::string oldScreen(const std::string &name) const {
    return file + "-" + name.substr(5, name.rfind('-') - 5) + ".screen";
  }
  static void side(const std::string &path, const std::optional<std::string> &data) {
    if (data ? !replace(path, data->data(), data->size()) : unlink(path.c_str()) && errno != ENOENT)
      throw std::runtime_error("Cannot save pairing settings");
  }
  static bool marked(const std::string &path) {
    struct stat st{};
    return !lstat(path.c_str(), &st) || errno != ENOENT;
  }
  void adopt(Settings &s) const {
    std::tuple<bool, time_t, long, std::string> best{false, INT64_MIN, 0, ""};
    int bad = 0;
    bool closed = false;
    for (auto &entry : std::filesystem::directory_iterator(dir)) {
      std::string name = entry.path().filename();
      if (name.ends_with(".closed") && legacy(name.substr(0, name.size() - 7))) closed = true;
      if (!legacy(name)) continue;
      std::string path = entry.path();
      Settings candidate{};
      timespec modified{};
      Ids devices;
      try { devices = readList(path, candidate, &modified); } catch (...) { ++bad; continue; }
      if (!candidate.length) continue;
      time_t last = 0;
      for (auto &[id, when] : readSeen(path)) if (devices.contains(id)) last = std::max(last, when);
      best = std::max(best, std::tuple{!devices.empty(), last ? last : modified.tv_sec, last ? 0L : modified.tv_nsec, name});
    }
    auto &name = std::get<3>(best);
    if (bad && !std::get<0>(best)) throw std::runtime_error("Cannot read all old pairing lists. Refusing to start empty");
    std::optional<Lock> held;
    std::optional<std::string> origin, seen, muted, restore;
    if (!name.empty()) {
      auto path = dir + "/" + name;
      held.emplace(path);
      origin = name + "\n";
      auto devices = readList(path, s);
      if (!s.length || (devices.empty() && std::get<0>(best))) throw std::runtime_error("Old pairing list changed. Try again");
      for (auto &id : devices) *origin += id + "\n";
      if (marked(path + ".muted")) muted = "";
      try { seen = contents(path + ".seen"); } catch (...) { warn("Cannot read old connection times"); }
      restore = contents(path + ".screen");
    } else if (live_host_identity(&s) != 1) throw std::runtime_error("Cannot create host identity");
    if (bad) warn("Unreadable old pairing lists: " + std::to_string(bad));
    // A previous attempt may have stopped before publishing, even with a different display.
    if (auto prior = source().first; !prior.empty()) side(oldScreen(prior), {});
    side(file + ".origin", origin);
    if (origin) side(oldScreen(name), restore);
    side(file + ".seen", seen);
    side(file + ".muted", muted);
    side(file + ".closed", closed ? std::optional<std::string>("") : std::nullopt);
    // Make the side-file renames durable before publishing the list.
    int fd = open(dir.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    bool ready = fd >= 0 && !fsync(fd);
    if (fd >= 0) close(fd);
    if (!ready || !replace(file, s.saved, s.length)) throw std::runtime_error("Cannot save host vault");
  }
  // The old copy can only take imported devices away. `held` is the port lock: without
  // it a list that is there and needs no change still does.
  void start(Settings &s, const std::optional<Lock> &held) const {
    std::unique_ptr<Live, decltype(&live_free)> l(live_new(0), live_free);
    live_reports(l.get(), dir.c_str());
    s.length = 0;
    auto current = readList(file, s);
    if (!s.length) return needs(held), adopt(s);
    auto [name, imported] = source();
    if (name.empty()) return;
    Settings old{};
    Ids kept;
    try { kept = readList(dir + "/" + name, old); } catch (...) { return; }
    if (!old.length || live_same_host(&s, &old) != 1) return;
    bool changed = false;
    for (auto &id : current) if (!kept.contains(id) && imported.find("\n" + id + "\n") != imported.npos) {
      if (live_remove_viewer_only(&s, id.c_str()) != 1) throw std::runtime_error("Cannot apply a removal from 0.15");
      changed = true;
    }
    if (changed) needs(held), save(s), live_removed(true);
  }
  // live_open waited with its own copy of the list, `s`. What is on file counts: a viewer
  // removed meanwhile never connects, one let in meanwhile stays, and a new pairing adds
  // only itself. It throws if the file can't be read, a check fails or the device that
  // connected is new and can't be saved: never carry on with the list from before the wait.
  void settle(Live *l, Settings &s, const Settings &before) const {
    auto held = tryLock();
    Settings onFile = before;
    onFile.length = 0;
    load(onFile);
    if (live_settle_pairings(l, &s, &onFile) < 1) throw std::runtime_error("settle failed");
    if (live_pairings(l, &s) < 1) return void(live_saved(l, false)); // removed meanwhile: the host closes it
    bool saved = true;
    if (live_new_pairing(l)) try {
      needs(held);
      save(s);
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unchanged: %s\n", e.what());
      saved = false;
    }
    if (!live_saved(l, saved)) throw std::runtime_error("The new device isn't saved");
  }
  bool remove(Settings &s, const char *id, bool only = false) const {
    auto before = s;
    if ((only ? live_remove_viewer_only : live_remove_viewer)(&s, id) != 1) return false;
    try {
      save(s);
    } catch (...) {
      live_removed(false);
      s = before;
      throw;
    }
    live_removed(true);
    try {
      auto name = source().first;
      if (name.empty()) return true;
      auto path = dir + "/" + name;
      Lock held(path);
      Settings old{};
      readList(path, old);
      int changed = old.length ? live_remove_copy(&old, &before, &s) : -1;
      if (changed < 0 || (changed && !replace(path, old.saved, old.length))) throw std::runtime_error("Cannot update old list");
    } catch (...) { warn("Cannot update the old list. Laminar 0.15 could still let the removed device in"); }
    return true;
  }
  // Before a wait: the list on file, or the one from before while that can't be read.
  void refresh(Settings &s) const try {
    load(s);
  } catch (const std::exception &e) {
    fprintf(stderr, "Pairings unchanged: %s\n", e.what());
  }
  static bool replace(const std::string &file, const void *data, size_t size) {
    auto tmp = file + ".XXXXXX";
    int fd = mkstemp(tmp.data());
    if (fd < 0) return false;
    bool ok = write(fd, data, size) == ssize_t(size) && !fsync(fd);
    if (close(fd) || !ok || rename(tmp.c_str(), file.c_str())) {
      unlink(tmp.c_str());
      return false;
    }
    return true;
  }
  void save(const Settings &s) const {
    if (!replace(file, s.saved, s.length)) throw std::runtime_error("Cannot save host vault");
    syncLogin();
  }
};
