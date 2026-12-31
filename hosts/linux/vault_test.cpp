// Run on Linux with liblaminar_live.a (docs/linux-host-list.md). Never publish to the login service.
#include "Live.h"
#define live_login_sync(s, control, names, size) ((void)(names))
// No host or desktop. Stand in only for a running session with device 1.
static int ended;
static bool newPairing;
static int sessionHasDevice(Live *, const Settings *s);
static int settled(Live *, Settings *s, const Settings *onFile) { return newPairing || (*s = *onFile, true); }
#define live_pairings sessionHasDevice
#define live_settle_pairings settled
#define live_new_pairing(l) newPairing
#define live_saved(l, saved) (saved)
#include "vault.h"
static int sessionHasDevice(Live *, const Settings *s) { return Vault::ids(*s).contains("0000000000000001"); }
#define live_end(l, why) (ended = (why))
#include "reach.h"
#include <cassert>
#include <fstream>
#include <sys/wait.h>

namespace fs = std::filesystem;
const char *one = "0000000000000001", *two = "0000000000000002", *three = "0000000000000003";

std::string bytes(const Settings &s) { return std::string((const char *)s.saved, s.length); }
std::string identity() {
  Settings s{};
  assert(live_host_identity(&s) == 1);
  return bytes(s);
}
// Keep a real certificate and key. Give the first viewer two generations of descendants.
std::string family(std::string data, bool extra = false) {
  auto at = data.find("\"pin\":\"\"");
  assert(at != data.npos);
  data.insert(at + 7, "a");
  data.pop_back();
  data += R"(,"id":1,"name":"Private phone","others":[{"pin":"b","secret":[],"id":2,"by":1},{"pin":"c","secret":[],"id":3,"by":2})";
  if (extra) data += R"(,{"pin":"d","secret":[],"id":4,"by":1})";
  return data + "]}";
}
void put(const std::string &path, const std::string &data = "") {
  assert(Vault::replace(path, data.data(), data.size()));
}
std::string get(const std::string &path) {
  std::ifstream f(path);
  assert(f);
  return {std::istreambuf_iterator<char>(f), {}};
}
void stamp(const std::string &path, time_t seconds) {
  timespec times[] = {{seconds, 0}, {seconds, 0}};
  assert(!utimensat(AT_FDCWD, path.c_str(), times, 0));
}
Settings start(const Vault &v) {
  auto lock = v.tryLock();
  Settings s{};
  v.start(s, lock);
  return s;
}
void refuses(const Vault &v) {
  try { start(v); } catch (const std::runtime_error &) { return; }
  assert(false);
}
Vault::Ids devices(const std::string &path) {
  Settings s{};
  auto result = Vault::readList(path, s);
  assert(s.length);
  return result;
}
void race(const Vault &a, const Vault &b) {
  int go[2];
  assert(!pipe(go));
  pid_t pid = fork();
  assert(pid >= 0);
  if (!pid) {
    char c;
    assert(read(go[0], &c, 1) == 1);
    auto s = start(a);
    put(a.file + ".child", bytes(s));
    _exit(0);
  }
  assert(write(go[1], "x", 1) == 1);
  auto s = start(b);
  int status;
  assert(waitpid(pid, &status, 0) == pid && status == 0);
  assert(s.length && bytes(s) == get(a.file + ".child") && bytes(s) == get(a.file));
  close(go[0]);
  close(go[1]);
}

int main() {
  char home[] = "/tmp/laminar-vault-XXXXXX";
  if (!mkdtemp(home) || setenv("HOME", home, 1)) return 2;
  auto vault = [](int port) { return Vault(":0", "127.0.0.1:" + std::to_string(port), false); };
  auto v = vault(8789);
  auto dir = v.dir + "/";
  auto old = [&](int port) { return dir + "host-:0-127.0.0.1:" + std::to_string(port); };
  auto tail = [&](int port) { return dir + "host-wayland-100.64.0.1:" + std::to_string(port); };
  Vault moved(":0", "100.64.0.1:8789", false), switched("wayland", "127.0.0.1:8789", false);
  assert(v.file == dir + "host-8789" && moved.file == v.file && switched.file == v.file);
  assert(v.screen == moved.screen && switched.screen != v.screen);
  race(vault(8790), Vault("wayland", "100.64.0.1:8790", false));
  {
    auto held = moved.lock();
    int fd = open((switched.file + ".lock").c_str(), O_RDWR);
    assert(fd >= 0 && flock(fd, LOCK_EX | LOCK_NB) < 0 && errno == EWOULDBLOCK);
    close(fd);
    auto otherPort = vault(8790).lock();
  }
  auto blank = identity(), paired = family(blank), other = family(identity());
  put(old(8789), paired);
  stamp(old(8789), 1);
  put(tail(8789), identity()); // Tailscale was just installed. This newer list is empty.
  put(old(8789) + ".muted");
  put(old(8789) + ".screen", "1280 720");
  put(old(8789) + ".seen", std::string(one) + " 2\n");
  put(dir + "host-:2-127.0.0.2:8789", "damaged");
  put(dir + "host-:2-127.0.0.2:8789.closed");
  put(old(8791), other);
  race(switched, moved);
  assert(bytes(start(v)) == paired && get(old(8789)) == paired && get(tail(8789)) != paired);
  assert(get(v.screen) == "1280 720" && !fs::exists(switched.screen));
  assert(fs::exists(v.file + ".closed") && fs::exists(v.file + ".muted"));
  assert(get(v.file + ".seen") == get(old(8789) + ".seen"));
  assert(Vault::ids(start(vault(8790))).empty());
  assert(bytes(start(vault(8791))) == other && !fs::exists(vault(8791).file + ".closed"));

  // Compare known connection times with mtime in both directions. Ignore departed devices.
  for (int port : {8792, 8793}) {
    put(old(port), paired);
    put(old(port) + ".seen", std::string(one) + " 10\n" + two + " 30\n0000000000000009 99\n");
    stamp(old(port), 90);
    put(tail(port), other);
    stamp(tail(port), port == 8792 ? 20 : 40);
    assert(bytes(start(vault(port))) == (port == 8792 ? paired : other));
  }
  auto log = dir + "laminar.log";
  assert(get(log).find("Private phone") == std::string::npos);
  put(old(8794), blank);
  assert(bytes(start(vault(8794))) == blank);
  put(old(8795), "bad");
  put(tail(8795), paired);
  assert(!chmod(tail(8795).c_str(), 0644));
  refuses(vault(8795));
  assert(!fs::exists(vault(8795).file) && get(old(8795)) == "bad");
  // A readable empty list must not mask an unreadable populated one.
  put(old(8795), blank);
  put(tail(8795) + ".closed");
  refuses(vault(8795));
  for (auto suffix : {"", ".origin", ".closed", ".muted", ".seen", "-:0.screen"})
    assert(!fs::exists(vault(8795).file + suffix));
  assert(get(old(8795)) == blank && get(tail(8795)) == paired);
  assert(!chmod(tail(8795).c_str(), 0600));
  assert(bytes(start(vault(8795))) == paired);
  put(vault(8795).file, "bad new");
  put(old(8795), paired);
  refuses(vault(8795));
  assert(get(vault(8795).file) == "bad new");

  // A failed lock writes nothing. Interrupt after the side files, change the source, retry.
  auto retry = vault(8796);
  put(old(8796), paired);
  fs::create_directory(retry.file + ".lock");
  refuses(retry);
  assert(!fs::exists(retry.file) && !fs::exists(retry.file + ".origin"));
  fs::remove(retry.file + ".lock");
  fs::create_directory(old(8796) + ".lock");
  refuses(retry);
  assert(!fs::exists(retry.file) && !fs::exists(retry.file + ".origin"));
  fs::remove(old(8796) + ".lock");
  put(old(8796) + ".muted");
  put(old(8796) + ".screen", "stale");
  fs::create_directory(retry.file + ".closed");
  refuses(retry);
  assert(!fs::exists(retry.file) && fs::exists(retry.file + ".muted"));
  fs::remove(retry.file + ".closed");
  fs::remove(old(8796) + ".muted");
  fs::remove(old(8796));
  put(tail(8796), other);
  assert(bytes(start(retry)) == other && !fs::exists(retry.file + ".muted"));
  assert(!fs::exists(retry.screen));

  // The app can remove just the parent, then the whole remaining subtree.
  Reach::file.emplace(v);
  Reach::command(R"({"cmd":"remove","id":"0000000000000001","only":true})");
  assert(devices(v.file) == Vault::Ids({two, three}) && devices(old(8789)) == devices(v.file));
  Reach::command(R"({"cmd":"remove","id":"0000000000000002"})");
  assert(devices(v.file).empty() && devices(old(8789)).empty());
  put(old(8789), paired);
  put(tail(8789), other);
  assert(Vault::ids(start(v)).empty()); // neither old list can add anyone back

  // 0.15 removed the parent alone. The fourth device was only ever on the new list.
  auto back = vault(8797);
  put(old(8797), paired);
  auto s = start(back);
  put(back.file, family(blank, true));
  fs::remove(old(8797));
  assert(Vault::ids(start(back)).size() == 4);
  put(old(8797), "broken");
  assert(Vault::ids(start(back)).size() == 4);
  assert(live_remove_viewer_only(&s, one) == 1);
  put(old(8797), bytes(s));
  assert(Vault::ids(start(back)) == Vault::Ids({two, three, "0000000000000004"}));
  assert(devices(back.file).size() == 3);
  {
    auto held = back.tryLock();
    Settings cli{};
    back.start(cli, held);
    assert(!Reach::viewers(back, cli, two));
    assert(devices(back.file) == Vault::Ids({"0000000000000004"}) && devices(old(8797)).empty());
  }
  // 0.15 recreated the old path with another certificate. Even matching IDs are independent.
  auto recreated = vault(8800);
  put(old(8800), paired);
  start(recreated);
  fs::remove(old(8800));
  put(old(8800), identity());
  assert(bytes(start(recreated)) == paired && get(recreated.file) == paired);
  put(old(8800), other);
  {
    auto held = recreated.tryLock();
    Settings cli{};
    recreated.start(cli, held);
    assert(recreated.remove(cli, one));
  }
  assert(devices(recreated.file).empty() && get(old(8800)) == other);
  // The old lock now fails. Never roll the new list back.
  fs::remove(tail(8796) + ".lock");
  fs::create_directory(tail(8796) + ".lock");
  {
    auto held = retry.tryLock();
    Settings cli{};
    retry.start(cli, held);
    assert(!Reach::viewers(retry, cli, one));
  }
  assert(devices(retry.file).empty() && get(tail(8796)) == other);
  assert(get(log).find("0.15 could still let") != std::string::npos);
  // Another process removes the connected viewer. Nothing sets this process's changed flag.
  auto active = vault(8798);
  put(old(8798), paired);
  start(active);
  Reach::file.emplace(active);
  Reach::changed = false;
  assert(Reach::running(nullptr));
  auto child = fork();
  assert(child >= 0);
  if (!child) {
    auto held = active.tryLock();
    Settings cli{};
    active.start(cli, held);
    _exit(Reach::viewers(active, cli, one));
  }
  int status;
  assert(waitpid(child, &status, 0) == child && status == 0);
  sleep(1);
  assert(!Reach::changed && !Reach::running(nullptr) && ended == 3);

  // A damaged old file cannot be replaced, and cannot prevent a removal from the new file.
  auto damaged = vault(8799);
  put(old(8799), paired);
  start(damaged);
  put(old(8799), "damaged");
  Reach::file.emplace(damaged);
  Reach::command(R"({"cmd":"remove","id":"0000000000000001"})");
  assert(devices(damaged.file).empty() && get(old(8799)) == "damaged");

  // The lock can't be taken. Nothing is written, and nothing says it was. Device 1, which is
  // on the list, still gets in, and so does a host that starts now.
  auto stuck = vault(8801);
  put(old(8801), paired);
  auto was = start(stuck), now = was;
  fs::remove(stuck.file + ".lock");
  fs::create_directory(stuck.file + ".lock");
  stuck.settle(nullptr, now, was);
  assert(bytes(now) == paired && bytes(start(stuck)) == paired);
  auto fails = [](auto &&act) { try { act(); } catch (const std::runtime_error &) { return true; } return false; };
  newPairing = true;
  put(stuck.file + ".new", family(blank, true));
  Vault::readList(stuck.file + ".new", now);
  assert(fails([&] { stuck.settle(nullptr, now, was); }) && get(stuck.file) == paired);
  Reach::file.emplace(stuck);
  Reach::allow = true;
  Reach::command(R"({"cmd":"remove","id":"0000000000000001"})");
  assert(get(stuck.file) == paired);
  Reach::file.emplace(Vault(":0", "127.0.0.1:8801", true));
  assert(Reach::letIn("{}") == -1 && get(stuck.file) == paired);
  // A removal made in 0.15 can't be saved, so it isn't passed over either. Nor does a first start make a list.
  put(old(8801), blank);
  refuses(stuck);
  fs::create_directory(vault(8802).file + ".lock");
  refuses(vault(8802));
  assert(!fs::exists(vault(8802).file));
  // And with it the new device is saved.
  fs::remove(stuck.file + ".lock");
  stuck.settle(nullptr, now, was);
  assert(devices(stuck.file).size() == 4);
  fs::remove_all(home);
  puts("Linux vault tests passed");
}
