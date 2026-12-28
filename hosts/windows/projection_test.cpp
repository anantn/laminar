// projection_test OUT.txt loss|loss2 exclusive|extended
// projection_test OUT.txt places
// projection_test OUT.txt [two|crash|crash2] [pc|duplicate|extend|second [exclusive|extended]]
// Run on an unused signed-in PC with laminar-guard.exe beside this program.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <memory>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#include "Live.h"
#include "transaction.h"

using ccd::require;
using std::string;
using std::to_string;
static FILE *out;
extern "C" uint64_t live_clock(void) { return uint64_t(std::chrono::steady_clock::now().time_since_epoch().count()); }
static std::wstring displays() {
  std::wstring all;
  for (DWORD i = 0;; ++i) {
    DISPLAY_DEVICEW d{};
    d.cb = sizeof d;
    DEVMODEW m{};
    m.dmSize = sizeof m;
    if (!EnumDisplayDevicesW(nullptr, i, &d, 0)) break;
    if (!(d.StateFlags & DISPLAY_DEVICE_ACTIVE) || !EnumDisplaySettingsW(d.DeviceName, ENUM_CURRENT_SETTINGS, &m)) continue;
    wchar_t line[160];
    swprintf(line, 160, L" [%ls %lux%lu@%lu at %ld,%ld%ls]", d.DeviceName + 4, m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency,
             m.dmPosition.x, m.dmPosition.y, d.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE ? L" main" : L"");
    all += line;
  }
  return all;
}
static const auto start = GetTickCount64();
static void say(const string &what, const std::wstring &state = displays()) {
  fprintf(out, "%llu ms %s%ls\n", GetTickCount64() - start, what.c_str(), state.c_str());
  fflush(out);
}
// Without Windows' numbers: of two that mirror each other, either can give the pair its number.
// Config::matches() tells the monitors apart.
static std::wstring places(std::wstring s) {
  for (size_t i = 0; (i = s.find(L"DISPLAY", i)) != s.npos; i += 7)
    while (i + 7 < s.size() && iswdigit(s[i + 7])) s.erase(i + 7, 1);
  return s;
}
static bool back(const std::wstring &was, DWORD limit) {
  const auto began = GetTickCount64();
  auto now = displays();
  while (places(now) != places(was) && GetTickCount64() - began < limit) {
    Sleep(50);
    now = displays();
  }
  say(string(places(now) == places(was) ? "layout back after " : "LAYOUT STILL DIFFERENT after ") +
      to_string(GetTickCount64() - began) + " ms", now);
  return places(now) == places(was);
}

struct Screen {
  string label;
  UINT w, h;
  GUID id{};
  Screen(const char *name, UINT width, UINT height) : label(name), w(width), h(height) {
    ccd::require(SUCCEEDED(CoCreateGuid(&id)), "GUID");
  }
};
struct Choice { const char *name; UINT flag; };
static constexpr Choice choices[] = {
    {"pc", SDC_TOPOLOGY_INTERNAL}, {"duplicate", SDC_TOPOLOGY_CLONE},
    {"extend", SDC_TOPOLOGY_EXTEND}, {"second", SDC_TOPOLOGY_EXTERNAL}};
struct Row {
  Choice choice;
  bool exclusive;
  string before = "?", fresh = "?", after = "?", error, times;
  bool setup = true, restored = false;
  LONG refused = 0;
  ccd::Name monitorA, monitorB;
  Row(Choice p, bool alone) : choice(p), exclusive(alone) {}
  const char *mode() const { return exclusive ? "exclusive" : "extended"; }
  string label() const { return string(choice.name) + " | " + mode(); }
  bool kept() const { return before != "?" && before == after; }
  void fail(const string &what) {
    if (error.empty()) error = what;
    say(what);
  }
};

static bool mirrored(const ccd::Config &c, size_t i) {
  auto p = c.source(i).position;
  for (size_t j = 0; j < c.paths.size(); ++j)
    if (j != i && c.source(j).position.x == p.x && c.source(j).position.y == p.y) return true;
  return false;
}

// GDI lists a clone just once. Look for the lease's target and its desktop origin.
static string projection(const ccd::Slot &slot, const ccd::Config &c) {
  for (size_t i = 0; i < c.paths.size(); ++i) {
    auto &t = c.paths[i].targetInfo;
    if (t.id != slot.target || !virtual_display::equalLuid(t.adapterId, slot.adapter)) continue;
    if (c.paths.size() == 1) return "virtual only";
    return mirrored(c, i) ? "duplicated" : "extended";
  }
  return "virtual off";
}

// The same test builds against the old host, which had no separate add.
template <class Driver = virtual_display::Lease>
static string raw(Row &r, const Screen &s, const std::wstring &was, bool choose = false, ccd::Config *seen = nullptr) {
  string what = (choose ? "Choose " : "Remembered? ") + string(r.choice.name) + " " + s.label;
  string result = "?";
  ccd::Slot slot{};
  try {
    auto lease = Driver::open();
    ccd::require(bool(lease), "Virtual display unavailable");
    lease->identity(s.id, slot);
    auto began = GetTickCount64();
    string error;
    try {
      if constexpr (requires { lease->add(s.w, s.h, 60); }) {
        lease->add(s.w, s.h, 60);
        if (choose) Sleep(1000);
      } else
        lease->attach(s.w, s.h, 60);
    } catch (const std::exception &e) {
      error = e.what(); // A connected but inactive or cloned display can throw here.
    }
    say(what + " raw " + to_string(GetTickCount64() - began) + " ms " + error);
    ccd::require(slot.active, "No display added");
    if (choose) {
      auto rc = SetDisplayConfig(0, nullptr, 0, nullptr, SDC_APPLY | r.choice.flag);
      what += " SetDisplayConfig=" + to_string(rc);
      if (rc) r.refused = rc;
    }
    Sleep(1000);
    lease->check();
    auto active = ccd::query();
    result = projection(slot, active);
    if (!r.monitorB.empty()) {
      for (auto name : {&r.monitorA, &r.monitorB}) {
        result += name == &r.monitorA ? " A=" : " B=";
        result += !active.containsTarget(*name) ? "off" : mirrored(active, active.index(*name)) ? "clone" : "on";
      }
    }
    if (seen) *seen = active;
    say(what + " -> " + result);
  } catch (const std::exception &e) {
    say(what + " failed: " + e.what());
    r.setup = false;
  }
  // A disabled target is invisible to displays(). If removal failed, let the
  // driver's lease expire before reusing this identity, even on PC screen only.
  DWORD limit = 15000;
  if (slot.active) {
    say("Lease removal failed, waiting for driver timeout");
    Sleep(virtual_display::timeout + 250);
    limit -= virtual_display::timeout + 250;
    r.setup = false;
  }
  if (!back(was, limit)) r.setup = false;
  return result;
}

static bool right(const ccd::Config &original, const Screen &s, const Row &r) {
  auto c = ccd::query();
  auto main = c.primary();
  auto &m = c.source(main);
  if (original.containsTarget(c.names[main]) || m.width != s.w || m.height != s.h) return false;
  auto rate = c.paths[main].targetInfo.refreshRate;
  if (!rate.Denominator || std::abs(double(rate.Numerator) / rate.Denominator - 60) > 0.25) return false;
  if (!r.monitorB.empty() && (!_wcsicmp(c.names[main].c_str(), r.monitorA.c_str()) ||
                              !_wcsicmp(c.names[main].c_str(), r.monitorB.c_str()))) return false;
  if (r.exclusive) return c.names.size() == 1;
  if (c.names.size() != original.names.size() + 1 || !c.contains(original)) return false;
  auto offset = c.source(c.index(original.names[original.primary()])).position;
  for (size_t i = 0; i < original.names.size(); ++i) {
    auto &a = original.source(i), &b = c.source(c.index(original.names[i]));
    if ((!b.position.x && !b.position.y) || a.width != b.width || a.height != b.height ||
        int64_t(b.position.x) - offset.x != a.position.x ||
        int64_t(b.position.y) - offset.y != a.position.y) return false;
    const auto &t = original.paths[i].targetInfo, &u = c.paths[c.index(original.names[i])].targetInfo;
    if (t.rotation != u.rotation || std::abs(double(t.refreshRate.Numerator) / t.refreshRate.Denominator -
                                             double(u.refreshRate.Numerator) / u.refreshRate.Denominator) > 0.25) return false;
  }
  return true;
}

static void run(Row &r, const std::wstring &was, std::vector<std::thread> &workers,
                const ccd::Config &original, bool untouched = false) {
  say(string("Begin ") + r.choice.name + (r.exclusive ? " exclusive" : " extended"));
  Screen a("a", 1280, 762), b("b", 1000, 700), c("c", 1440, 900);
  if (!untouched) {
    for (auto s : {&a, &b, &c}) {
      raw(r, *s, was, true);
      if (!r.monitorB.empty() && r.refused) return;
    }
    r.before = raw(r, a, was);
    if (r.monitorB.empty()) r.fresh = raw(r, Screen("new", a.w, a.h), was);
  }

  for (bool reconnect : {false, true}) try {
    ccd::Transaction t;
    int step = 0;
    for (auto s : {&a, &b, &a, &c, &b}) {
      string label = reconnect ? "Reconnect a" : "Session " + to_string(++step) + " " + s->label;
      auto began = GetTickCount64();
      string error;
      try {
        t.attach(s->id, s->w, s->h, 60, true, r.exclusive);
      } catch (const std::exception &e) {
        error = e.what();
      }
      auto ms = to_string(GetTickCount64() - began);
      r.times += (r.times.empty() ? "" : ",") + ms;
      if (error.empty()) say(label + " " + ms + " ms");
      else r.fail(label + " " + ms + " ms: " + error);
      try {
        for (auto until = GetTickCount64() + 1000; GetTickCount64() < until; Sleep(5))
          t.stayAlone();
        if (right(original, *s, r)) say(label + " later: right");
        else r.fail(label + " later: wrong layout");
      } catch (const std::exception &e) {
        r.fail(label + " later: " + e.what());
      }
      if (reconnect || !r.error.empty()) break;
    }
    bool finished = t.finish();
    if (!finished) r.fail("finish failed");
    r.restored = back(was, 10000) && ccd::query().matches(original);
    if (!finished || !r.restored) break;
    workers.push_back(desktop_icons::watch(ccd::Journal::location(), desktop_icons::location(), 2000));
  } catch (const std::exception &e) {
    r.fail(string("Session: ") + e.what());
    r.restored = back(was, 10000);
    break;
  }
  if (untouched) return;
  r.after = raw(r, a, was);
  say(r.kept() ? "choice kept" : "CHOICE CHANGED OR UNKNOWN");
}

// The event name starts with the parent's PID.
template <class Driver = virtual_display::Lease>
static int hold(const char *event) {
  ccd::Handle stop(OpenEventA(SYNCHRONIZE, FALSE, event));
  ccd::Handle parent(OpenProcess(SYNCHRONIZE, FALSE, std::stoul(event)));
  constexpr GUID id{0x42558a61, 0xbe13, 0x4fee, {0xae, 0x18, 0x66, 0x94, 0x74, 0x23, 0xd2, 0xa1}};
  ccd::Slot slot{};
  auto lease = Driver::open();
  require(bool(lease), "No holder lease");
  lease->identity(id, slot);
  if constexpr (requires { lease->add(1024, 768, 60); }) lease->add(1024, 768, 60);
  else ccd::attempt([&] { lease->attach(1024, 768, 60); }); // it stays, whatever the layout
  HANDLE events[] = {stop.value, parent.value};
  auto rc = WaitForMultipleObjects(2, events, FALSE, 600000);
  lease->check();
  return rc == WAIT_OBJECT_0 || rc == WAIT_OBJECT_0 + 1 ? 0 : 1;
}

static HANDLE child(const string &args) {
  char path[32768];
  auto n = GetModuleFileNameA(nullptr, path, sizeof path);
  require(n && n < sizeof path, "Program path");
  string cmd = "\"" + string(path) + "\" " + args;
  STARTUPINFOA si{};
  si.cb = sizeof si;
  PROCESS_INFORMATION pi{};
  require(CreateProcessA(path, cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW,
                         nullptr, nullptr, &si, &pi), "Start child");
  CloseHandle(pi.hThread);
  return pi.hProcess;
}
static DWORD ended(HANDLE process, DWORD limit) {
  DWORD code;
  if (WaitForSingleObject(process, limit) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &code))
    return code;
  TerminateProcess(process, 1);
  WaitForSingleObject(process, 3000);
  return 1;
}

static std::wstring steady() {
  auto last = displays();
  auto since = GetTickCount64();
  for (auto until = since + 15000; GetTickCount64() < until;) {
    Sleep(50);
    auto now = displays();
    if (now != last) since = GetTickCount64();
    last = now;
    if (!now.empty() && GetTickCount64() - since >= 1000) return now;
  }
  throw std::runtime_error("Layout never settled");
}

struct Holder {
  string name = to_string(GetCurrentProcessId()) + "-Projection";
  ccd::Handle event{CreateEventA(nullptr, TRUE, FALSE, name.c_str())};
  HANDLE process = nullptr;
  ccd::Name a, b;
  // ALL_PATHS may list several sources for the same available target.
  void wait(bool both) {
    for (int i = 0; i < 200; ++i) {
      ccd::Config all;
      if (ccd::attempt([&] { all = ccd::query(QDC_ALL_PATHS); }) && all.containsTarget(a)) {
        b.clear();
        for (auto &n : all.names)
          if (!n.empty() && _wcsicmp(n.c_str(), a.c_str())) {
            require(b.empty() || !_wcsicmp(n.c_str(), b.c_str()), "Extra monitor");
            b = n;
          }
        if (both == !b.empty()) return;
      }
      Sleep(50);
    }
    throw std::runtime_error("Wrong monitors available");
  }
  void startPair(const Choice *choice) {
    auto one = ccd::query();
    require(one.names.size() == 1, "Expected A alone");
    a = one.names.front();
    wait(false);
    ResetEvent(event.value);
    process = child("--hold " + name);
    wait(true);
    Sleep(1000);
    if (choice) {
      auto rc = SetDisplayConfig(0, nullptr, 0, nullptr, SDC_APPLY | choice->flag);
      say(string("Pair ") + choice->name + " SetDisplayConfig=" + to_string(rc));
      require(!rc, "Pair choice failed");
    }
  }
  void stop() {
    if (!process) return;
    SetEvent(event.value);
    ccd::Handle p(std::exchange(process, nullptr));
    auto rc = ended(p.value, 5000);
    wait(false);
    require(!rc, "Holder failed");
  }
  ~Holder() { ccd::attempt([&] { stop(); }); }
};

static const char *yes(bool ok) { return ok ? "yes" : "no"; }
static bool sessions(Row &row, const std::wstring &was, const ccd::Config &original,
                     std::vector<std::thread> &workers, string &table) {
  ccd::Config on;
  raw(row, Screen("new", 1280, 762), was, false, &on);

  bool other = (on.containsTarget(row.monitorA) && !original.containsTarget(row.monitorA)) ||
               (on.containsTarget(row.monitorB) && !original.containsTarget(row.monitorB));
  bool ok = row.setup;
  if (!ok) Sleep(4000);
  for (bool untouched : {true, false}) {
    Row r = row;
    r.setup = true;
    string kind = untouched ? "untouched" : "chosen";
    say(kind);
    try {
      require(ccd::query().matches(original), "Pair layout changed");
      run(r, was, workers, original, untouched);
    } catch (const std::exception &e) { r.fail(e.what()); }
    bool pass = r.setup && r.error.empty() && (r.refused || (r.restored && (untouched || r.kept())));
    string result = r.refused ? "not possible (" + to_string(r.refused) + ")" : "OK";
    table += r.label() + " | " + kind + " | " + (row.setup ? yes(other) : "FAILED") + " | " +
             (pass ? result : "FAILED") + " | " + r.times + "\n";
    if (!pass && untouched) Sleep(4000);
    ok &= pass;
  }
  return ok;
}

// The exit code tells the parent which side of attach the timer caught.
static int crash(char **v) {
  if (!freopen((string(v[7]) + ".err").c_str(), "a", stderr) || !(out = fopen(v[7], "w"))) return 1;
  GUID id{};
  string guid = v[2];
  require(SUCCEEDED(CLSIDFromString(std::wstring(guid.begin(), guid.end()).c_str(), &id)), "GUID");
  UINT w = std::stoul(v[3]), h = std::stoul(v[4]), ms = std::stoul(v[6]);
  require(ms <= 30000, "Crash time");
  ccd::Transaction t;
  ccd::Handle returned(CreateEventW(nullptr, TRUE, FALSE, nullptr));
  std::atomic<DWORD> code = 40;
  auto began = GetTickCount64();
  std::thread timer([&] {
    auto due = began + ms;
    if (!ms) {
      WaitForSingleObject(returned.value, 30000);
      due = GetTickCount64() + 1500;
    }
    auto now = GetTickCount64();
    if (due > now) Sleep(DWORD(due - now));
    say("terminating after " + to_string(GetTickCount64() - began) + " ms");
    TerminateProcess(GetCurrentProcess(), code.load());
  });
  try {
    t.attach(id, w, h, 60, true, !strcmp(v[5], "exclusive"));
    say("attach returned after " + to_string(GetTickCount64() - began) + " ms", L"");
    code = 41;
  } catch (const std::exception &e) {
    code = 1;
    say(string("attach failed: ") + e.what());
  }
  SetEvent(returned.value);
  timer.join();
  return 1;
}

static bool crashes(Row &r, const Screen &a, const std::wstring &was, const ccd::Config &original,
                    const string &file, string &table, bool pair) {
  wchar_t guid[40];
  require(StringFromGUID2(a.id, guid, 40), "GUID");
  string args = "--crash " + string(guid, guid + wcslen(guid)) + " " + to_string(a.w) + " " +
                to_string(a.h) + " " + r.mode() + " ";
  ccd::Journal journal{ccd::Journal::location()};
  r.before = raw(r, a, was, true);
  require(r.setup, "Crash setup failed");
  if (pair && r.refused) {
    table += r.label() + " | not possible (" + to_string(r.refused) + ")\n";
    return true;
  }
  require(!r.refused, "Choice refused");
  bool ok = true;
  for (int ms : {1550, 1700, 2000, 2600, 0}) {
    string moment = ms ? to_string(ms) : "session";
    string path = file + "." + r.choice.name + "." + r.mode() + "." + moment;
    string elapsed = "timeout";
    bool gone = false, pass = false;
    DWORD code = 1;
    r.after = "?";
    r.setup = true;
    try {
      require(places(displays()) == places(was) && ccd::query().matches(original) && !journal.exists(), "Bad crash baseline");
      say("Crash " + moment + " log " + path + " stderr " + path + ".err");
      ccd::Handle p(child(args + to_string(ms) + " \"" + path + "\""));
      code = ended(p.value, 40000);
      auto began = GetTickCount64();
      for (; GetTickCount64() - began < 20000; Sleep(50)) {
        // Let the guard take the abandoned mutex first. It doesn't wait for us.
        gone = !journal.exists();
        if (!gone) continue;
        bool restored = false;
        if (ccd::attempt([&] {
              ccd::Lock lock(50);
              restored = places(displays()) == places(was) && ccd::query().matches(original) && !journal.exists();
            }) && restored) {
          auto msBack = GetTickCount64() - began;
          if (msBack <= 20000) elapsed = to_string(msBack);
          break;
        }
      }
      say("Child exit " + to_string(code) + ", layout back ms " + elapsed);
      r.after = raw(r, a, was);
      pass = (code == 41 || (ms && code == 40)) && elapsed != "timeout" && r.setup && r.kept();
    } catch (const std::exception &e) { say(e.what()); }
    table += r.label() + " | " + moment + " | " + yes(code == 41) + " | " + elapsed +
             " | " + yes(gone) + " | " + yes(r.kept()) + (pass ? "\n" : " FAILED\n");
    if (!pass && ms) Sleep(4000);
    ok &= pass;
  }
  return ok;
}

static bool matrix(std::vector<Row> &rows, const std::wstring &alone, const string &file,
                   bool pair, bool two, std::vector<std::thread> &workers) {
  string table = two ? "\nchoice | mode | kind | Windows turns the other on | session | ms a,b,a,c,b,reconnect a\n"
                     : "\nchoice | mode | moment | attach had returned | layout back after ms | journal gone | choice kept\n";
  bool ok = true;
  for (auto &r : rows) {
    bool pass = true;
    // What a failed row left. It can name the holder's monitor, which is gone.
    if (!ccd::attempt([] { ccd::recover(); })) DeleteFileW(ccd::Journal::location().c_str());
    try {
      Holder holder;
      if (pair) {
        holder.startPair(&r.choice);
        r.monitorA = holder.a;
        r.monitorB = holder.b;
      }
      auto was = pair ? steady() : alone;
      auto original = ccd::query();
      if (!pair) require(original.names.size() == 1, "Expected A alone");
      say(r.label() + " original", was);
      for (auto &name : original.names)
        say("  active ", name);
      if (two) pass = sessions(r, was, original, workers, table);
      else pass = crashes(r, Screen("a", 1280, 762), was, original, file, table, pair);
      if (pair) {
        holder.stop();
        require(back(alone, 15000), "A alone");
        if (two) {
          holder.startPair(nullptr);
          auto again = steady();
          bool kept = places(again) == places(was) && ccd::query().matches(original);
          say(string("Pair choice kept: ") + yes(kept), again);
          table += r.label() + " | pair reconnected | | " + yes(kept) + "\n";
          pass &= kept;
          holder.stop();
          require(back(alone, 15000), "A alone");
        }
      }
    } catch (const std::exception &e) {
      r.fail(e.what());
      table += r.label() + " | FAILED " + e.what() + "\n";
      pass = false;
    }
    if (!pass) Sleep(4000);
    ok &= pass;
  }
  if (pair) ok &= ccd::attempt([] {
    Holder holder;
    holder.startPair(&choices[2]);
    say("Reset pair to extend", steady());
    auto c = ccd::query();
    require(c.names.size() == 2 && !mirrored(c, 0), "Pair did not extend");
    holder.stop();
  });
  fprintf(out, "%s", table.c_str());
  return ok;
}

// How often the driver loses its displays: connects and changes of size, one after the other.
static bool losses(bool pair, bool exclusive, int count) {
  int changes = 0, connects = 0, lost = 0, other = 0, after = 0;
  bool again = false;
  ULONGLONG began = 0;
  auto alone = displays();
  auto end = GetTickCount64() + 130000;
  while (changes < count && GetTickCount64() < end) {
    if (!ccd::attempt([] { ccd::recover(); })) DeleteFileW(ccd::Journal::location().c_str());
    Screen a("a", 1280, 762), b("b", 1000, 700), c("c", 1440, 900);
    try {
      Holder holder;
      if (pair) holder.startPair(&choices[2]), steady();
      for (int round = 0; round < 4 && GetTickCount64() < end; ++round) {
        ccd::Transaction t;
        ++connects;
        for (auto s : {&a, &b, &a, &c, &b}) {
          if (GetTickCount64() >= end) break;
          ++changes;
          began = GetTickCount64();
          t.attach(s->id, s->w, s->h, 60, true, exclusive);
          if (again) ++after, again = false;
          Sleep(300);
        }
        require(t.finish(), "finish failed");
      }
    } catch (const std::exception &e) {
      bool gone = !strcmp(e.what(), "Virtual display lost");
      ++(gone ? lost : other);
      again |= gone;
      say("change " + to_string(changes) + " after " + to_string(GetTickCount64() - began) + " ms: " + e.what());
      back(alone, 10000);
    }
  }
  fprintf(out, "%d connects, %d attaches, %d lost, after it the next one worked %d times, %d other errors\n", connects, changes, lost, after, other);
  return true;
}

// Windows remembers other places of the two monitors for each size of a viewer. They have to be
// where they were all the same, after a connect and after changes of size.
static bool moved() {
  const auto alone = displays();
  bool ok = true;
  {
    Holder holder;
    holder.startPair(&choices[2]);
    auto was = steady();
    auto original = ccd::query();
    say("original", was);
    Row r(choices[2], false);
    r.monitorA = holder.a, r.monitorB = holder.b;
    Screen a("a", 1280, 762), b("b", 1000, 700);
    for (auto s : {&a, &b}) {
      ccd::Transaction t;
      t.attach(s->id, s->w, s->h, 60, true);
      auto c = ccd::query();
      // The holder's monitor goes to the left of everything.
      LONG left = 0;
      for (size_t i = 0; i < c.names.size(); ++i) left = std::min(left, c.source(i).position.x);
      auto &m = c.modes[c.paths[c.index(holder.b)].sourceInfo.modeInfoIdx].sourceMode;
      m.position = {left - LONG(m.width), 0};
      auto rc = SetDisplayConfig(UINT(c.paths.size()), c.paths.data(), UINT(c.modes.size()), c.modes.data(),
                                 SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE | SDC_ALLOW_CHANGES);
      Sleep(1000);
      say(s->label + " moved, rc=" + to_string(rc));
      require(!rc && !right(original, *s, r), "Windows didn't move it");
      require(t.finish() && back(was, 10000), "finish failed");
    }
    ccd::Transaction t;
    for (auto s : {&a, &b, &a, &b}) {
      auto began = GetTickCount64();
      t.attach(s->id, s->w, s->h, 60, true);
      auto ms = to_string(GetTickCount64() - began);
      Sleep(1500);
      bool fine = right(original, *s, r);
      say(s->label + " after " + ms + " ms: " + (fine ? "right" : "WRONG LAYOUT"));
      ok &= fine;
    }
    ok &= t.finish() && back(was, 10000) && ccd::query().matches(original);
  }
  return back(alone, 15000) && ok;
}

int main(int n, char **v) try {
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  if (n == 3 && !strcmp(v[1], "--hold")) return hold(v[2]);
  if (n == 8 && !strcmp(v[1], "--crash")) return crash(v);
  bool two = n > 2 && !strcmp(v[2], "two");
  bool pair = two || (n > 2 && !strcmp(v[2], "crash2"));
  bool extra = pair || (n > 2 && !strcmp(v[2], "crash"));
  if (n < 2) return 2;
  if (n == 4 && !strncmp(v[2], "loss", 4)) { // OUT.txt loss|loss2 exclusive|extended
    if (!(out = fopen(v[1], "w"))) return 2;
    losses(!strcmp(v[2], "loss2"), !strcmp(v[3], "exclusive"), 60);
    return fclose(out);
  }
  if (n == 3 && !strcmp(v[2], "places")) {
    if (!(out = fopen(v[1], "w"))) return 2;
    bool ok = false;
    try { ok = moved(); } catch (const std::exception &e) { say(e.what()); }
    fprintf(out, "%s\n", ok ? "PASSED" : "FAILED");
    fclose(out);
    return ok ? 0 : 1;
  }
  const char *file = v[1];
  if (extra) {
    ++v;
    --n;
  }
  if (n > 4 || (n == 4 && strcmp(v[3], "exclusive") && strcmp(v[3], "extended"))) return 2;
  std::vector<Row> rows;
  for (auto choice : choices)
    if (n == 2 || !strcmp(v[2], choice.name))
      for (bool exclusive : {true, false})
        if (n < 4 || !strcmp(v[3], exclusive ? "exclusive" : "extended"))
          rows.emplace_back(choice, exclusive);
  if (rows.empty() || !(out = fopen(file, "w"))) return 2;
  auto was = displays();
  say("before", was);
  std::vector<std::thread> workers;
  workers.reserve(4 * rows.size());
  bool ok = true;
  if (extra) ok = matrix(rows, was, file, pair, two, workers);
  else for (auto &r : rows) {
    try {
      run(r, was, workers, ccd::query());
      if (r.refused) r.setup = false;
    } catch (const std::exception &e) {
      r.fail(string("Test: ") + e.what());
    } catch (...) {
      r.fail("Test: unknown exception");
    }
  }
  for (auto &worker : workers)
    if (worker.joinable()) worker.join();
  ok &= back(was, 15000);
  if (!extra) fprintf(out, "\nchoice | mode | Windows a/new | setup | session | ms a,b,a,c,b,reconnect a | layout back | choice kept (a after)\n");
  if (!extra) for (auto &r : rows) {
    fprintf(out, "%s | %s | %s/%s | %s | %s | %s | %s | %s (%s)\n", r.choice.name,
            r.exclusive ? "exclusive" : "extended", r.before.c_str(), r.fresh.c_str(),
            r.setup ? "OK" : "FAILED", r.error.empty() ? "OK" : r.error.c_str(), r.times.c_str(),
            r.restored ? "yes" : "no", r.kept() ? "yes" : "no", r.after.c_str());
    ok &= r.setup && r.error.empty() && r.restored && r.kept();
  }
  fprintf(out, "%s\n", ok ? "PASSED" : "FAILED");
  fclose(out);
  return ok ? 0 : 1;
} catch (const std::exception &e) {
  fprintf(stderr, "%s\n", e.what());
  return 1;
}
