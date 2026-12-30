#pragma once
#include "icons.h"
#include "note.h"
#include "stay.h"
#include <windows.h>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <vector>
#include "placement.h"

namespace ccd {
using Path = DISPLAYCONFIG_PATH_INFO;
using Mode = DISPLAYCONFIG_MODE_INFO;
using Name = std::wstring;
inline bool equalLuid(const LUID &a, const LUID &b) {
  return a.LowPart == b.LowPart && a.HighPart == b.HighPart;
}
inline void require(bool ok, const char *message) {
  if (!ok)
    throw std::runtime_error(message);
}
inline bool sameRate(DISPLAYCONFIG_RATIONAL a, DISPLAYCONFIG_RATIONAL b) {
  return a.Denominator && b.Denominator
             ? uint64_t(a.Numerator) * b.Denominator == uint64_t(b.Numerator) * a.Denominator
             : a.Numerator == b.Numerator && a.Denominator == b.Denominator;
}

// Device paths are durable. Mode indices, source/target IDs and LUIDs are
// meaningful only within a single CCD query.
struct Config {
  std::vector<Path> paths;
  std::vector<Mode> modes;
  std::vector<Name> names;

  size_t index(const Name &name) const {
    auto it = std::find_if(names.begin(), names.end(),
                           [&](const auto &n) { return !_wcsicmp(name.c_str(), n.c_str()); });
    require(it != names.end(), "Missing monitor");
    return it - names.begin();
  }
  const DISPLAYCONFIG_SOURCE_MODE &source(size_t i) const {
    return modes.at(paths.at(i).sourceInfo.modeInfoIdx).sourceMode;
  }
  const DISPLAYCONFIG_VIDEO_SIGNAL_INFO &signal(size_t i) const {
    return modes.at(paths.at(i).targetInfo.modeInfoIdx).targetMode.targetVideoSignalInfo;
  }
  // They show the same.
  bool together(size_t i, size_t j) const {
    auto p = source(i).position, q = source(j).position;
    return i != j && p.x == q.x && p.y == q.y;
  }
  bool duplicated(size_t i) const {
    for (size_t j = 0; j < paths.size(); ++j)
      if (together(i, j)) return true;
    return false;
  }
  size_t primary() const {
    for (size_t i = 0; i < names.size(); ++i) {
      auto p = source(i).position;
      if (!p.x && !p.y)
        return i;
    }
    throw std::runtime_error("No primary");
  }
  void check() const {
    require(!paths.empty() && paths.size() == names.size(), "Invalid path count");
    for (size_t i = 0; i < names.size(); ++i) {
      auto &p = paths[i];
      require(
          (p.flags & DISPLAYCONFIG_PATH_ACTIVE) && !names[i].empty() && index(names[i]) == i &&
              modes.at(p.sourceInfo.modeInfoIdx).infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE &&
              modes.at(p.targetInfo.modeInfoIdx).infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET &&
              source(i).width && source(i).height,
          "Invalid active path");
    }
    primary();
  }
  void translate(size_t i) {
    auto origin = source(i).position;
    // Cloned paths may share a mode. Translate each source exactly once.
    for (auto &m : modes) {
      if (m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
        continue;
      auto &p = m.sourceMode.position;
      auto x = int64_t(p.x) - origin.x, y = int64_t(p.y) - origin.y;
      require(x >= INT32_MIN && x <= INT32_MAX && y >= INT32_MIN && y <= INT32_MAX,
              "Invalid display coordinates");
      p = {LONG(x), LONG(y)};
    }
  }
  bool containsTarget(const Name &name) const {
    return std::any_of(names.begin(), names.end(),
                       [&](auto &v) { return !_wcsicmp(v.c_str(), name.c_str()); });
  }
  bool contains(const Config &other) const {
    for (auto &n : other.names)
      if (!containsTarget(n))
        return false;
    return true;
  }
  // Whether the monitors of `saved` have their own size, rate and rotation, and their places
  // to each other. Another display beside them can have moved them all together.
  bool arranged(const Config &saved) const {
    if (!contains(saved)) return false;
    auto hz = [](const Path &p) {
      auto r = p.targetInfo.refreshRate;
      return r.Denominator ? double(r.Numerator) / r.Denominator : 0;
    };
    auto first = source(index(saved.names.at(0))).position, home = saved.source(0).position;
    for (size_t j = 0; j < saved.names.size(); ++j) {
      auto i = index(saved.names[j]);
      auto &a = source(i), &b = saved.source(j);
      if (a.width != b.width || a.height != b.height ||
          int64_t(a.position.x) - first.x != int64_t(b.position.x) - home.x ||
          int64_t(a.position.y) - first.y != int64_t(b.position.y) - home.y ||
          paths[i].targetInfo.rotation != saved.paths[j].targetInfo.rotation ||
          std::abs(hz(paths[i]) - hz(saved.paths[j])) > 0.25)
        return false;
    }
    return true;
  }
  bool matches(const Config &saved) const {
    if (names.size() != saved.names.size() || !contains(saved))
      return false;
    for (size_t i = 0; i < names.size(); ++i) {
      auto j = saved.index(names[i]);
      auto &a = source(i), &b = saved.source(j);
      auto &t = paths[i].targetInfo, &u = saved.paths[j].targetInfo;
      auto &v = signal(i), &w = saved.signal(j);
      if (a.width != b.width || a.height != b.height || a.pixelFormat != b.pixelFormat ||
          a.position.x != b.position.x || a.position.y != b.position.y ||
          t.rotation != u.rotation || t.scaling != u.scaling ||
          t.scanLineOrdering != u.scanLineOrdering || !sameRate(t.refreshRate, u.refreshRate) ||
          v.activeSize.cx != w.activeSize.cx || v.activeSize.cy != w.activeSize.cy ||
          v.totalSize.cx != w.totalSize.cx || v.totalSize.cy != w.totalSize.cy ||
          v.pixelRate != w.pixelRate || !sameRate(v.vSyncFreq, w.vSyncFreq) ||
          !sameRate(v.hSyncFreq, w.hSyncFreq) || v.scanLineOrdering != w.scanLineOrdering)
        return false;
    }
    return true;
  }
  // Never submit a saved list that would drop a newly attached monitor.
  Config restored(const Config &saved) const {
    require(names.size() == saved.names.size() && contains(saved), "Monitor set changed");
    Config result = *this;
    for (size_t i = 0; i < names.size(); ++i) {
      size_t j = saved.index(names[i]);
      auto &p = result.paths[i];
      auto &t = p.targetInfo;
      const auto &s = saved.paths[j].targetInfo;
      result.modes.at(p.sourceInfo.modeInfoIdx).sourceMode = saved.source(j);
      result.modes.at(t.modeInfoIdx).targetMode.targetVideoSignalInfo = saved.signal(j);
      t.rotation = s.rotation;
      t.scaling = s.scaling;
      t.refreshRate = s.refreshRate;
      t.scanLineOrdering = s.scanLineOrdering;
    }
    require(result.matches(saved), "Conflicting display sources");
    return result;
  }
  Config single(size_t i) const {
    auto p = paths.at(i);
    Config result{{p}, {modes.at(p.sourceInfo.modeInfoIdx), modes.at(p.targetInfo.modeInfoIdx)},
                  {names.at(i)}};
    result.paths[0].sourceInfo.modeInfoIdx = 0;
    result.paths[0].targetInfo.modeInfoIdx = 1;
    result.translate(0);
    result.check();
    return result;
  }
  void log(const char *label) const {
    note("%s (%zu)\n", label, names.size());
    for (size_t i = 0; i < names.size(); ++i) {
      auto &a = source(i);
      auto &t = paths[i].targetInfo;
      note("  %ls %ux%u %u/%u Hz rot=%u pos=(%ld,%ld)%s\n", names[i].c_str(), a.width,
              a.height, t.refreshRate.Numerator, t.refreshRate.Denominator, unsigned(t.rotation),
              a.position.x, a.position.y, !a.position.x && !a.position.y ? " primary" : "");
    }
  }
};

inline Config query(UINT flags = QDC_ONLY_ACTIVE_PATHS) {
  for (int attempt = 0; attempt < 6; ++attempt) {
    UINT n = 0, m = 0;
    require(!GetDisplayConfigBufferSizes(flags, &n, &m), "CCD sizes");
    Config c;
    c.paths.resize(n);
    c.modes.resize(m);
    DISPLAYCONFIG_TOPOLOGY_ID id{};
    auto rc = QueryDisplayConfig(flags, &n, c.paths.data(), &m, c.modes.data(),
                                 flags == QDC_DATABASE_CURRENT ? &id : nullptr);
    if (rc == ERROR_INSUFFICIENT_BUFFER)
      continue;
    require(!rc, "CCD query");
    c.paths.resize(n);
    c.modes.resize(m);
    for (auto &p : c.paths) {
      auto &t = p.targetInfo;
      DISPLAYCONFIG_TARGET_DEVICE_NAME name{};
      name.header = {DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, sizeof(name), t.adapterId, t.id};
      auto status = DisplayConfigGetDeviceInfo(&name.header);
      if (flags == QDC_ALL_PATHS && (status || !t.targetAvailable || !name.monitorDevicePath[0])) {
        c.names.emplace_back();
        continue;
      }
      require(!status && name.monitorDevicePath[0],
              "No monitor device path");
      c.names.emplace_back(name.monitorDevicePath);
    }
    if (flags == QDC_ONLY_ACTIVE_PATHS)
      c.check();
    return c;
  }
  throw std::runtime_error("CCD unstable");
}

// quiet: without a word, for the next one after a refusal.
inline void submit(Config c, bool apply, bool quiet = false) {
  c.check();
  for (UINT op : {SDC_VALIDATE, SDC_APPLY}) {
    if (op == SDC_APPLY && !apply)
      return;
    auto rc = SetDisplayConfig(UINT(c.paths.size()), c.paths.data(), UINT(c.modes.size()),
                               c.modes.data(), SDC_USE_SUPPLIED_DISPLAY_CONFIG | op);
    if (!quiet || !rc) note("CCD %s rc=%ld\n", op == SDC_VALIDATE ? "validate" : "apply", rc);
    if (rc && !quiet)  // always logged: 5 (access denied) is a permission prompt on screen
      fprintf(stderr, "CCD %s refused rc=%ld\n", op == SDC_VALIDATE ? "validate" : "apply", rc);
    require(!rc, "CCD rejected configuration");
  }
}

// A disabled target is absent from the active query. Rebind by device
// path, retaining the source number only when still offered by the adapter.
// A cloned pair must share one source-mode record.
inline Config reactivated(const Config &saved, const Config &available) {
  Config result;
  auto same = [](const Path &a, const Path &b) {
    return a.sourceInfo.id == b.sourceInfo.id && equalLuid(a.sourceInfo.adapterId, b.sourceInfo.adapterId);
  };
  for (size_t i = 0; i < saved.names.size(); ++i) {
    auto &old = saved.paths[i];
    auto named = [&](size_t k, size_t j) { return !_wcsicmp(available.names[j].c_str(), saved.names[k].c_str()); };
    // Its duplicates have to share the source, and nobody else may.
    auto fits = [&](size_t j) {
      for (size_t k = 0; k < saved.names.size(); ++k) {
        bool together = same(saved.paths[k], old);
        if (k < i && same(result.paths[k], available.paths[j]) != together) return false;
        bool offered = !together || k == i;
        for (size_t n = 0; n < available.paths.size() && !offered; ++n)
          offered = named(k, n) && same(available.paths[n], available.paths[j]);
        if (!offered) return false;
      }
      return true;
    };
    // Duplicated with a display of another adapter, a monitor is listed as a target of that
    // adapter, with only the source they share. So the number can be another one, too.
    size_t j = available.paths.size();
    for (int step = 0; step < 3 && j == available.paths.size(); ++step)
      for (j = 0; j < available.paths.size(); ++j)
        if (named(i, j) && (step == 1 || available.paths[j].sourceInfo.id == old.sourceInfo.id) && (step == 2 || fits(j)))
          break;
    require(j < available.paths.size(), "Original target or source unavailable");
    auto p = old;
    auto &a = available.paths[j];
    p.sourceInfo.adapterId = a.sourceInfo.adapterId;
    p.sourceInfo.id = a.sourceInfo.id;
    p.targetInfo.adapterId = a.targetInfo.adapterId;
    p.targetInfo.id = a.targetInfo.id;
    auto src = saved.modes.at(old.sourceInfo.modeInfoIdx);
    src.adapterId = p.sourceInfo.adapterId;
    src.id = p.sourceInfo.id;
    p.sourceInfo.modeInfoIdx = UINT(result.modes.size());
    for (auto &m : result.modes) {
      if (m.infoType == src.infoType && m.id == src.id &&
          m.adapterId.HighPart == src.adapterId.HighPart && m.adapterId.LowPart == src.adapterId.LowPart)
        p.sourceInfo.modeInfoIdx = UINT(&m - result.modes.data());
    }
    if (p.sourceInfo.modeInfoIdx == result.modes.size())
      result.modes.push_back(src);
    auto dst = saved.modes.at(old.targetInfo.modeInfoIdx);
    dst.adapterId = p.targetInfo.adapterId;
    dst.id = p.targetInfo.id;
    p.targetInfo.modeInfoIdx = UINT(result.modes.size());
    result.modes.push_back(dst);
    result.paths.push_back(p);
    result.names.push_back(saved.names[i]);
  }
  result.check();
  require(result.matches(saved), "Conflicting original sources");
  return result;
}

// Only for SetDisplayConfig: Windows supplies the target timing.
inline Config extended(const Config &before, const Config &all, auto target, UINT w, UINT h, UINT hz) {
  auto c = reactivated(before, all);
  POINTL at{};
  for (size_t i = 0; i < c.paths.size(); ++i) {
    auto &s = c.source(i);
    auto right = int64_t(s.position.x) + s.width;
    require(right <= INT32_MAX, "Invalid display coordinates");
    if (right > at.x) at = {LONG(right), s.position.y};
  }
  for (auto i = target.find(all); i < all.paths.size(); i = target.find(all, i + 1)) {
    auto p = all.paths[i];
    auto &s = p.sourceInfo;
    auto &t = p.targetInfo;
    if (std::any_of(c.paths.begin(), c.paths.end(), [&](auto &q) {
          return q.sourceInfo.id == s.id && equalLuid(q.sourceInfo.adapterId, s.adapterId);
        })) continue;
    require(!c.containsTarget(all.names[i]), "Refusing original target");
    Mode m{DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, s.id, s.adapterId, {}};
    m.sourceMode = {w, h, DISPLAYCONFIG_PIXELFORMAT_32BPP, at};
    s.modeInfoIdx = UINT(c.modes.size());
    t.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
    t.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
    t.scaling = DISPLAYCONFIG_SCALING_PREFERRED;
    t.refreshRate = {hz, 1};
    t.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
    c.modes.push_back(m);
    c.paths.push_back(p);
    c.names.push_back(all.names[i]);
    return c;
  }
  throw std::runtime_error("No free source for virtual display");
}

inline void promote(const Name &name) {
  auto c = query();
  auto i = c.index(name);
  if (i != c.primary()) {
    c.translate(i);
    submit(c, true);
  }
  auto after = query();
  after.log("After primary selection");
  require(after.matches(c) && after.primary() == after.index(name), "Primary verification failed");
}

struct Handle {
  HANDLE value;
  explicit Handle(HANDLE h) : value(h) { require(h && h != INVALID_HANDLE_VALUE, "Win32 handle"); }
  Handle(const Handle &) = delete;
  ~Handle() { CloseHandle(value); }
};

// Bounded, versioned native CCD records. Never use values from this file
// as adapter IDs in a SetDisplayConfig call.
struct Record {
  Path path;
  Mode source, target;
  wchar_t name[128];
};
struct Header {
  UINT magic, count, bytes, checksum;
};
using window_placement::Desktop;
struct DesktopHeader {
  POINT cursor;
  BOOL hasCursor;
  UINT count;
};
inline UINT checksum(const void *data, size_t bytes, UINT hash = 2166136261u) {
  auto p = static_cast<const BYTE *>(data);
  for (size_t i = 0; i < bytes; ++i)
    hash = (hash ^ p[i]) * 16777619u;
  return hash;
}
struct Journal {
  Name file;
  static Name location() {
    wchar_t dir[32768];
    DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", dir, 32768);
    require(n && n < 32768, "LOCALAPPDATA");
    return Name(dir) + L"\\Laminar\\topology.bin";
  }
  bool exists() const {
    if (GetFileAttributesW(file.c_str()) != INVALID_FILE_ATTRIBUTES)
      return true;
    DWORD error = GetLastError();
    require(error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND, "Journal inaccessible");
    return false;
  }
  void save(const Config &c, const Desktop &desk = {}, bool update = false) const {
    c.check();
    require(c.paths.size() <= 64, "Too many displays");
    std::vector<Record> records(c.paths.size());
    for (size_t i = 0; i < c.paths.size(); ++i) {
      auto &r = records[i];
      r.path = c.paths[i];
      r.source = c.modes.at(r.path.sourceInfo.modeInfoIdx);
      r.target = c.modes.at(r.path.targetInfo.modeInfoIdx);
      require(c.names[i].size() < 128, "Monitor name");
      wcscpy(r.name, c.names[i].c_str());
    }
    require(desk.windows.size() <= 4096, "Window inventory too large");
    DesktopHeader extra{desk.cursor, desk.hasCursor, UINT(desk.windows.size())};
    UINT displays = UINT(sizeof(Record) * records.size());
    UINT windows = UINT(sizeof(window_placement::Window) * extra.count);
    auto hash = checksum(&extra, sizeof(extra), checksum(records.data(), displays));
    Header h{0x324d414c, UINT(records.size()), UINT(displays + sizeof(extra) + windows),
             checksum(desk.windows.data(), windows, hash)};
    Name tmp = file + L".tmp";
    CreateDirectoryW(file.substr(0, file.rfind(L'\\')).c_str(), nullptr);
    {
      Handle f(CreateFileW(tmp.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, nullptr));
      DWORD n;
      require(WriteFile(f.value, &h, sizeof(h), &n, nullptr) && n == sizeof(h) &&
                  WriteFile(f.value, records.data(), displays, &n, nullptr) && n == displays &&
                  WriteFile(f.value, &extra, sizeof(extra), &n, nullptr) && n == sizeof(extra) &&
                  (!windows || (WriteFile(f.value, desk.windows.data(), windows, &n, nullptr) &&
                                n == windows)) &&
                  FlushFileBuffers(f.value),
              "Journal write");
    }
    // Only the transaction holding Lock may checkpoint its own published file.
    DWORD flags = MOVEFILE_WRITE_THROUGH | (update ? MOVEFILE_REPLACE_EXISTING : 0);
    require(MoveFileExW(tmp.c_str(), file.c_str(), flags), "Journal publish");
  }
  // Checkpoint against the live layout, before Windows can reflow windows
  // again. Clearing attached makes this idempotent on a mid-teardown crash.
  void beforeChange() const {
    Desktop desk;
    auto original = load(&desk);
    if (desk.windows.empty())
      return;
    auto current = query();
    // The watchdog may already have removed the virtual display. Its
    // resulting automatic moves are not evidence of user intent.
    if (original.contains(current))
      return;
    for (auto &w : desk.windows)
      if (w.alive())
        w.preserveMove(Desktop::locate(w.hwnd, original, current));
    save(original, desk, true);
  }
  Config load(Desktop *out = nullptr) const {
    Handle f(CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                         FILE_ATTRIBUTE_NORMAL, nullptr));
    Header h{};
    DWORD n;
    require(ReadFile(f.value, &h, sizeof(h), &n, nullptr) && n == sizeof(h) &&
                (h.magic == 0x314d414c || h.magic == 0x324d414c) && h.count && h.count <= 64 &&
                GetFileSize(f.value, nullptr) == sizeof(h) + h.bytes,
            "Invalid journal header");
    std::vector<Record> records(h.count);
    UINT displays = UINT(sizeof(Record) * h.count);
    require(ReadFile(f.value, records.data(), displays, &n, nullptr) && n == displays,
            "Truncated displays");
    auto hash = checksum(records.data(), displays);
    Desktop desk;
    if (h.magic == 0x324d414c) {
      DesktopHeader extra{};
      require(ReadFile(f.value, &extra, sizeof(extra), &n, nullptr) && n == sizeof(extra) &&
                  extra.count <= 4096, "Invalid desktop header");
      hash = checksum(&extra, sizeof(extra), hash);
      desk.cursor = extra.cursor;
      desk.hasCursor = extra.hasCursor;
      desk.windows.resize(extra.count);
      UINT bytes = UINT(sizeof(window_placement::Window) * extra.count);
      require(h.bytes == displays + sizeof(extra) + bytes &&
                  (!bytes || (ReadFile(f.value, desk.windows.data(), bytes, &n, nullptr) && n == bytes)),
              "Truncated desktop");
      hash = checksum(desk.windows.data(), bytes, hash);
      for (auto &w : desk.windows)
        require(!w.image[ARRAYSIZE(w.image) - 1] && w.home.monitor < h.count &&
                    w.home.relative.length == sizeof(WINDOWPLACEMENT), "Invalid window");
    } else
      require(h.bytes == displays, "Invalid legacy journal");
    require(hash == h.checksum, "Damaged journal");
    if (out)
      *out = std::move(desk);
    Config c;
    for (auto &r : records) {
      require(!r.name[127], "Invalid journal name");
      c.names.emplace_back(r.name);
      r.path.sourceInfo.modeInfoIdx = UINT(c.modes.size());
      c.modes.push_back(r.source);
      r.path.targetInfo.modeInfoIdx = UINT(c.modes.size());
      c.modes.push_back(r.target);
      c.paths.push_back(r.path);
    }
    c.check();
    return c;
  }
};

template <class F> bool attempt(F work) noexcept {
  try {
    work();
    return true;
  } catch (const std::exception &e) {
    fprintf(stderr, "CCD: %s\n", e.what());
    return false;
  }
}

struct System {
  Config active() { return query(); }
  void apply(Config c) { submit(std::move(c), true); }
  Config available() { return query(QDC_ALL_PATHS); }
  void database(const Config &saved) {
    auto db = query(QDC_DATABASE_CURRENT);
    require(db.contains(saved) && db.names.size() == saved.names.size() && db.contains(query()),
            "Database would change the monitor set");
    require(!SetDisplayConfig(0, nullptr, 0, nullptr, SDC_USE_DATABASE_CURRENT | SDC_APPLY),
            "CCD database restore");
  }
  void wait() { Sleep(100); }
};

struct LateWindows {
  std::vector<window_placement::Late> left;
  Config saved;
  Name journal;
  LONG number;
  ULONGLONG began;
  bool shifted; // the monitors have changed: Windows moves a busy window only when it wakes up
  DWORD input; // the last one before the restore

  static DWORD lastInput() {
    LASTINPUTINFO info{sizeof(info), 0};
    return GetLastInputInfo(&info) ? info.dwTime : 0;
  }
  void check() const {
    // Transaction takes Lock without waiting. Even a short hold here could
    // turn a viewer away. keep() changes the turn before it takes inventory.
    require(desktop_icons::ours(journal, number), "another session");
    require(GetTickCount64() - began < 15000, "time ran out");
  }
  bool retry(window_placement::Late &late) const {
    auto &w = late.item;
    auto home = [&] { return w.home.matches(Desktop::locate(w.hwnd, saved, saved)); };
    auto unchanged = [&] {
      window_placement::Place here;
      require(here.read(w.hwnd) && here.matches(late.left), "it moved");
    };
    auto remember = [&] { require(late.left.read(w.hwnd), "cannot read its place"); };
    check();
    require(w.alive(), "window gone");
    if (window_placement::Place here; shifted && !late.steady) {
      // Windows' own moves come within 10 ms of its waking up, all together (28 Dec 2026). So one
      // that stayed for a moment can go home. After any input a move can be a person's, also one
      // with the keyboard that waited for the window to answer.
      require(here.read(w.hwnd), "cannot read its place");
      auto now = GetTickCount64();
      if (!here.matches(late.left)) {
        require(lastInput() == input, "it moved");
        late.left = here;
        late.since = now;
        return false;
      }
      if (!window_placement::answers(w.hwnd)) {
        late.since = 0;
        return false;
      }
      if (!late.since)
        late.since = now;
      if (now - late.since < 500)
        return false;
      late.steady = true;
    }
    if (!home()) {
      unchanged();
      if (!window_placement::answers(w.hwnd))
        return false;
      require(lastInput() == input || GetForegroundWindow() != w.hwnd, "somebody uses it");
      // Some snap to a size of their own, as a terminal does, and are never quite as before.
      require(++late.tries <= 5, "it goes elsewhere each time");
      // The answer can take long enough for a drag or a new session to start.
      // Maximizing takes two moves. Remember where the first one left it.
      bool first = true;
      auto go = [&] {
        if (!first)
          remember();
        first = false;
        require(query().matches(saved), "monitors changed");
        require(w.alive(), "window gone");
        if (late.held())
          return false;
        unchanged();
        check();
        return true;
      };
      if (!window_placement::apply(w.hwnd, late.want, go))
        return false;
      if (!home()) {
        remember();
        return false;
      }
    }
    note("Window pid=%lu put back after %llu ms\n", w.pid, GetTickCount64() - began);
    return true;
  }
  bool operator()() {
    for (auto &late : left) {
      try {
        if (!retry(late))
          continue;
      } catch (const std::exception &e) {
        note("Window pid=%lu not put back: %s\n", late.item.pid, e.what());
      }
      late.item.hwnd = nullptr;
    }
    std::erase_if(left, [](const auto &late) { return !late.item.hwnd; });
    return !left.empty();
  }
};

// The lease (or driver watchdog) has already been released. Do not write
// anything if Windows has restored the original configuration itself.
template <class Backend> void restore(const Journal &j, Backend &system, bool shifted = false) {
  const bool journal = j.exists();
  if (!journal) {
    auto number = desktop_icons::putBack(desktop_icons::location(), journal);
    if constexpr (std::is_same_v<Backend, System>)
      Stay{}.settle(number, GetTickCount64()); // A crash just after clearing the journal.
    return;
  }
  Desktop desktop;
  auto saved = j.load(&desktop);
  auto verified = [&](bool initial = false) {
    for (int i = 0; i < 15; ++i) {
      Config current;
      if (attempt([&] { current = system.active(); })) {
        if (current.matches(saved))
          return true;
        if (initial && i && saved.contains(current))
          return false; // all temporary paths gone, repair without waiting
      }
      system.wait();
    }
    return false;
  };
  if (!verified(true)) {
    attempt([&] {
      auto current = system.active();
      require(saved.contains(current), "Unexpected monitor during recovery");
      system.apply(current.contains(saved) ? current.restored(saved)
                                           : reactivated(saved, system.available()));
    });
    if (!verified()) {
      system.database(saved);
      require(verified(), "Restore verification failed");
    }
  }
  auto final = system.active();
  final.log("Restored");
  require(final.matches(saved), "Restore changed before commit");
  auto verifiedAt = GetTickCount64();
  auto input = LateWindows::lastInput();
  auto late = desktop.restore(saved, final);
  auto began = GetTickCount64();
  // A long session's note must be fresh before a crash can leave it on its own.
  auto number = desktop_icons::putBack(desktop_icons::location(), journal);
  if (!late.empty())
    desktop_icons::restored.windows = LateWindows{std::move(late), std::move(saved), j.file, number, began, shifted, input};
  require(DeleteFileW(j.file.c_str()), "Cannot clear journal");
  if constexpr (std::is_same_v<Backend, System>)
    Stay{}.settle(number, verifiedAt);
}

struct Lock {
  Handle mutex{CreateMutexW(nullptr, FALSE, L"Local\\LaminarDisplayTransaction")};
  explicit Lock(DWORD wait = 0) {
    auto rc = WaitForSingleObject(mutex.value, wait);
    require(rc == WAIT_OBJECT_0 || rc == WAIT_ABANDONED, "Display transaction busy");
  }
  ~Lock() { ReleaseMutex(mutex.value); }
};
inline void recover() {
  // Another host may be in a session, or the guard of one that ended just now is putting the
  // displays back. A host that gave up here was gone without a word (24 Dec 2026).
  auto lock = [] {
    try {
      return std::make_unique<Lock>();
    } catch (const std::exception &) {
      note("Another Laminar program has changed the displays: waiting until it has put them back\n");
      return std::make_unique<Lock>(INFINITE);
    }
  }();
  System system;
  restore(Journal{Journal::location()}, system);
}
} // namespace ccd
