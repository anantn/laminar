#define _WIN32_WINNT 0x0A00
#define WINDOWS_FOUNDATION_UNIVERSALAPICONTRACT_VERSION 0x130000 // the list of changes in a capture
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <windns.h>
#include <bcrypt.h>
#include <algorithm>
#include <fstream>
#include <future>
#include <functional>
#include <memory>
#include <mutex>
#include <vector>
#include <stdexcept>
#include <string>
#include <thread>
#include "Feel.h"
#include "share.h"
#include <shellapi.h>
#include <shlobj.h>
#include <process.h>
#include "display.h"
#include "again.h"
#include "boost.h"
#include "audio.h"
#include "mic.h"
#include "capture.h"
#include "transaction.h"
#include "monitors.h"
#include "scale.h"
#include "shepherd.h"
#include "apps.h"
#include "drivers.h"
#include "lan.h"
#include "discovery.h"
#include "input.h"
#include "cursor.h"
#include "pad.h"
#include "locked.h"
#include "asking.h"
#include "playing.h"

// Never unwind a C++ exception through the Rust session owner.
struct WindowsIO {
  std::function<bool()> running, ready;
  std::function<bool(Action)> input;
  std::function<bool(Pad)> controller;
  std::function<bool(bool)> cursor;
  std::function<int(uint64_t)> service;
  std::exception_ptr failure;
  template<auto member, class T, class... Args>
  static T call(void *p, T stop, Args... args) noexcept {
    auto &io = *static_cast<WindowsIO *>(p);
    if (!io.failure) {
      try { return (io.*member)(args...); }
      catch (...) { io.failure = std::current_exception(); }
    }
    return stop;
  }
  static bool inject(void *p, Action a) { return call<&WindowsIO::input>(p, false, a); }
  static void pad(void *p, Pad state) { call<&WindowsIO::controller>(p, false, state); }
  static void report(void *p, bool position) { call<&WindowsIO::cursor>(p, false, position); }
  void run(Live *live) {
    // The session owner pumps WGC, encoding and input on this thread.
    HANDLE thread = GetCurrentThread();
    int previous = GetThreadPriority(thread);
    bool raised = previous < THREAD_PRIORITY_ABOVE_NORMAL &&
                  SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL);
    live_host_run(live, this,
      [](void *p) { return call<&WindowsIO::running>(p, false); },
      [](void *p) { return call<&WindowsIO::ready>(p, false); },
      [](void *p, uint64_t now, uint64_t) { return call<&WindowsIO::service>(p, -1, now); });
    if (raised) SetThreadPriority(thread, previous);
    if (failure) std::rethrow_exception(failure);
  }
};

static std::atomic<bool> interrupted{false};
// Blocked waiting for a viewer with no display kept (see the watcher).
static std::atomic<bool> idleWait{false};
static BOOL WINAPI interrupt(DWORD event) {
  interrupted = true;
  DesktopInput::shutdown();
  return event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT;
}

// Install only while serving. During blocking pairing there's no display
// lease or power request, and the default Ctrl-C behaviour is appropriate.
struct Serving {
  Serving() {
    if (!SetConsoleCtrlHandler(interrupt, TRUE))
      throw std::runtime_error("Console handler");
    timeBeginPeriod(1);
  }
  ~Serving() {
    timeEndPeriod(1);
    SetConsoleCtrlHandler(interrupt, FALSE);
  }
};

static void settleDesktop() {
  ccd::attempt([] {
    auto worker = desktop_icons::watch(ccd::Journal::location());
    if (worker.joinable())
      worker.detach();
  });
}

// Preserve teardown order even when capture or negotiation throws.
struct PhoneSession {
  std::unique_ptr<ccd::Transaction> session;
  std::unique_ptr<Shepherd> shepherd;

  void disconnect() {
    if (shepherd)
      shepherd->stop();
    bool restored = !session || session->finish();
    // Windows refuses display changes while a permission prompt is up, and
    // the monitors may still be off ("Viewer only"). Wait for an answer, at
    // the keyboard there, then put them back.
    if (!restored && session && asking()) {
      fprintf(stderr, "A permission prompt blocks restoring the displays; waiting for it\n");
      if (waitForPrompt(30 * 60 * 1000))
        restored = session->restoreAgain();
    }
    shepherd.reset();
    if (session) {
      session.reset();
      if (restored)
        settleDesktop();
    }
    monitors::hold(false);
    if (!restored) {
      fprintf(stderr, "Topology recovery failed. Retaining journal and stopping host.\n");
      std::exit(1);
    }
  }
  ~PhoneSession() { disconnect(); }
};

void vault(Settings &s, const char *name, bool save);
static void vaultOnce(Settings &s, const char *name, bool save);
// --remove-viewer runs as its own process: pick up its change before the
// next session, and while serving, so a removed viewer cannot take over.
struct Pairings {
  const char *name;
  FILETIME seen = {};
  void reload(Settings &s, Live *l) {
    WIN32_FILE_ATTRIBUTE_DATA a;
    if (!GetFileAttributesExA(name, GetFileExInfoStandard, &a) || !CompareFileTime(&a.ftLastWriteTime, &seen)) return;
    try {
      vaultOnce(s, name, false); // without a wait, which a running session would show
      seen = a.ftLastWriteTime;  // only now: a read that failed is tried again
      if (l) live_pairings(l, &s);
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings unchanged: %s\n", e.what());
    }
  }
};
static void vaultOnce(Settings &s, const char *name, bool save) {
  DATA_BLOB a = {}, b = {};
  if (save) {
    a = {DWORD(s.length), s.saved};
    if (!CryptProtectData(&a, nullptr, nullptr, nullptr, nullptr, CRYPTPROTECT_UI_FORBIDDEN, &b))
      throw std::runtime_error("DPAPI save");
    std::string pending = std::string(name) + ".new";
    std::ofstream out(pending, std::ios::binary);
    out.write((char *)b.pbData, b.cbData);
    out.close();
    LocalFree(b.pbData);
    if (!out || !MoveFileExA(pending.c_str(), name, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH))
      throw std::runtime_error("vault write");
  } else {
    std::ifstream in(name, std::ios::binary);
    if (!in) {
      if (GetFileAttributesA(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND) return;
      throw std::runtime_error("Can't read the paired devices"); // another program may hold the file for a moment
    }
    std::vector<uint8_t> data((std::istreambuf_iterator<char>(in)), {});
    a = {DWORD(data.size()), data.data()};
    if (!CryptUnprotectData(&a, nullptr, nullptr, nullptr, nullptr, CRYPTPROTECT_UI_FORBIDDEN,
                            &b) ||
        b.cbData > sizeof(s.saved))
      throw std::runtime_error("Invalid vault");
    memcpy(s.saved, b.pbData, s.length = b.cbData);
    LocalFree(b.pbData);
  }
}
// Another program, such as a virus scanner, may hold the file for a moment. A list that
// can't be read is never written over: whoever wanted to change it hears of it.
void vault(Settings &s, const char *name, bool save) {
  static std::atomic<bool> told = false;
  for (int left = 5;; Sleep(100)) try {
      vaultOnce(s, name, save);
      told = false;
      return;
    } catch (const std::exception &e) {
      if (--left) continue;
      if (!told.exchange(true)) note("The list of paired devices stays as it is: %s\n", e.what());
      throw;
    }
}
// A paired device lets a new one in: onto the list on file, and only then yes.
// On whichever thread waits in live_open or runs the session. The main loop
// reads the file again when it changes.
static const char *pairingsFile = nullptr;
static bool letsIn = false;
// Held from reading the list to writing it. Several threads change it, and
// --remove-viewer is a process of its own, which the lock on the second file keeps out.
static struct {
  std::mutex threads;
  HANDLE file = INVALID_HANDLE_VALUE;
  void lock() {
    threads.lock();
    file = CreateFileA("phone.dpapi.lock", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                       nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    OVERLAPPED start = {};
    if (file == INVALID_HANDLE_VALUE || !LockFileEx(file, LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &start)) {
      static bool told = false; // the thread that watches comes here every second
      if (!std::exchange(told, true)) note("The list of paired devices has no lock: %lu\n", GetLastError());
    }
  }
  void unlock() {
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    file = INVALID_HANDLE_VALUE;
    threads.unlock();
  }
} listOnFile;
// The pairing wait can last all day. Notice the switch even during that wait.
static void publishLogin(const Settings &settings) {
  char names[16384]{};
  if (live_login_sync(&settings, letsIn, names, sizeof names) != 1) return;
  auto &sh = share::state();
  {
    std::lock_guard lock(sh.m);
    if (sh.pending == names && sh.loginPossible == letsIn) return;
    sh.pending = names;
    sh.loginPossible = letsIn;
  }
  sh.publish();
}
static void watchLogin() {
  for (;;) {
    {
      std::lock_guard lock(listOnFile);
      Settings now{};
      // For a moment it can be unreadable. The devices stay then, as in the main loop.
      try { vault(now, pairingsFile, false); publishLogin(now); }
      catch (...) {}
    }
    Sleep(1000);
  }
}
static int32_t letIn(const char *added) {
  if (!letsIn || !pairingsFile) return 0;
  try {
    std::lock_guard one(listOnFile);
    Settings onFile = {};
    vault(onFile, pairingsFile, false);
    if (live_add_viewer(&onFile, added) != 1) return 0;
    vault(onFile, pairingsFile, true);
    publishLogin(onFile);
    auto &sh = share::state();
    std::string who;
    {
      std::lock_guard l(sh.m);
      who = sh.viewerId;
    }
    sh.list(onFile, who);
    return 1;
  } catch (const std::exception &e) {
    fprintf(stderr, "A new device wasn't saved: %s\n", e.what());
    return -1;
  }
}
// Devices removed on the app's This PC page go off the list on file, and `s`
// is that list. False: none were, or it can't be written now, and they stay
// asked for. `idle`: on the pipe's thread, and only while the host waits.
// Otherwise the session's loop takes them, so that it ends their session.
static bool takeRemovals(Settings &s, bool idle) {
  auto &sh = share::state();
  Settings list = s;
  std::string who;
  {
    // First this lock: a device that connects now is either checked against
    // the new file, or finds the removal still asked for.
    std::lock_guard one(listOnFile);
    std::map<std::string, bool> gone;
    {
      std::lock_guard l(sh.m);
      if (sh.removals.empty() || (idle && !sh.waiting) || GetTickCount64() < sh.retry) return false;
      gone.swap(sh.removals);
      who = sh.viewerId;
    }
    try {
      // As it is on file: a device may have been let in since.
      vault(list, pairingsFile, false);
      // Those a device let in go along, unless the person kept them.
      for (auto &[id, only] : gone) only ? live_remove_viewer_only(&list, id.c_str()) : live_remove_viewer(&list, id.c_str());
      vault(list, pairingsFile, true);
      publishLogin(list);
    } catch (const std::exception &e) {
      fprintf(stderr, "A device isn't removed yet: %s\n", e.what());
      std::lock_guard l(sh.m);
      sh.removals.merge(gone);
      sh.retry = GetTickCount64() + 1000;
      return false;
    }
  }
  s = list;
  sh.list(s, who);
  return true;
}
int32_t pairing(int32_t event, const char *text, uint32_t) {
  if (!event) return 1;
  // Typing a device's code needs the app or --pair, which need --share.
  return event == 6 ? letIn(text) : 0;
}
// `laminar.exe --stop` asks the running host to end its session as
// "restarting" and exit, so viewers dial again at once: an install then waits
// for it to go before forcing anything. A file beside the program, because
// the installer runs in another logon session than the host.
static std::wstring stopRequest() {
  wchar_t path[MAX_PATH];
  DWORD n = GetModuleFileNameW(nullptr, path, MAX_PATH);
  std::wstring dir(path, n);
  return dir.substr(0, dir.find_last_of(L'\\') + 1) + L"stop.request";
}

static bool displayOpens() try { return bool(openVirtualDisplay()); } catch (const std::exception &) { return false; }
// Started by the app: a start that fails leaves its reason in this file, in the
// folder it was started in, for the This PC page. Nobody sees this program's output.
static bool forApp = false;
constexpr const char *whyNot = "why-not.txt";

// The bridge holds stdin open for the life of the dialog. Only its pipe may
// receive the answer, which includes the new pairings.
static int invite() {
  auto say = [](const std::string &line) { return puts(line.c_str()) >= 0 && fflush(stdout) == 0; };
  auto failed = [&] { say(R"({"state":"failed"})"); return 1; };
  int open = lan::open(nullptr, NET_FW_IP_PROTOCOL_TCP);
  if (!open) { say(R"({"state":"blocked"})"); return 0; }
  if (GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)) != FILE_TYPE_PIPE) return failed();
  HANDLE in = GetStdHandle(STD_INPUT_HANDLE);
  auto here = [&] { return PeekNamedPipe(in, nullptr, 0, nullptr, nullptr, nullptr); };
  if (!here()) return 0;
  int count;
  auto words = CommandLineToArgvW(GetCommandLineW(), &count);
  if (!words) return failed();
  auto name = count == 3 ? apps::utf8(words[2]) : std::string();
  LocalFree(words);
  std::unique_ptr<Invite, decltype(&live_invite_close)> code(live_invite(name.c_str()), live_invite_close);
  if (!code) return failed();
  uint8_t dark[128 * 128];
  int side = live_invite_squares(code.get(), dark, sizeof dark);
  if (side <= 0) return failed();
  std::string squares;
  for (int n = 0; n < side * side; ++n) squares += dark[n] ? '1' : '0';
  if (!say(R"({"state":"code","side":)" + std::to_string(side) + R"(,"squares":")" + squares + "\"}")) return 1;
  std::vector<char> text(1 << 16);
  std::string last;
  for (bool on = true; on;) {
    on = here(); // Once more after it closes: an answer may have come since the last look.
    int state;
    while ((state = live_invite_poll(code.get(), text.data(), text.size())) < 0) text.resize(-state);
    if (state == 2) { say(std::string(R"({"state":"done","answer":)") + text.data() + "}"); break; }
    if (!on) break;
    if (state == 3) { say(R"({"state":"over"})"); break; }
    auto line = state == 0 ? R"({"state":"waiting"})"
                           : R"({"state":"phone","phone":)" + share::quote(text.data()) + "}";
    if (line != last && !say(line)) break;
    last = line;
    Sleep(200);
  }
  return 0;
}

int main(int argc, char **argv) try {
  if (argc == 3 && !strcmp(argv[1], "--invite")) return invite();
  if (int done = live_recognize(); done >= 0)
    return done;
  setvbuf(stderr, nullptr, _IONBF, 0);
  bool control = false, viewOnly = false, noAudio = false;
  bool outputSelected = false, extended = false, primary = false, av1 = true, audio = false;
  bool listViewers = false, shared = false;
  const char *removeViewer = nullptr;
#ifndef FIXTURE
  constexpr
#endif
  bool window = false, quality = false, play = false, probe = false;
  unsigned height = 1080, index = 0;
  std::string listen;
  bool lanToo = false;
  // --beside MONITOR: started by another host here, for one more of this PC's monitors in
  // the same viewer. It changes no display, sound, clipboard or file: those are the first one's.
  const char *beside = nullptr;
  int page = -1;
  for (int i = 1; i < argc; i++) {
    std::string a = argv[i];
    if (a == "--stop") {
      HANDLE f = CreateFileW(stopRequest().c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, 0, nullptr);
      if (f == INVALID_HANDLE_VALUE) return 1;
      CloseHandle(f);
      return 0;
    } else if (a == "--lan")
      lanToo = true;
    else if (a == "--lan-public")
      lanToo = lan::publicToo = true;
    else if (a == "--page" && i + 1 < argc)
      page = std::stoi(argv[++i]); // the web client's page for browsers; 0: its usual port
    else if (a == "--ask-nvidia")
      return !Display::nvidia(); // again.h
    else if (a == "--firewall")
      return lan::firewall();
    else if (a == "--drivers") {
      // The same administrator step, so Windows asks once. 1: the firewall still keeps
      // viewers out. 2: a driver isn't in. 4: they work after this PC's next start.
      auto in = drivers::install();
      // A new one takes a moment to answer.
      for (int i = 0; in == drivers::In && !displayOpens(); Sleep(250))
        if (++i == 12) in = drivers::AfterRestart;
      return (lanToo ? lan::firewall() : 0) | (in == drivers::NotIn ? 2 : in == drivers::AfterRestart ? 4 : 0);
    }
    else if (a == "--remove-setup") { // what --drivers did, for the uninstaller
      drivers::remove();
      intptr_t left = 0;
      // The service for locked screens, if a device was ever let in. It knows how to go.
      wchar_t folder[MAX_PATH];
      if (SHGetFolderPathW(nullptr, CSIDL_PROGRAM_FILES, nullptr, 0, folder) == S_OK)
        if (auto allow = std::wstring(folder) + L"\\Laminar\\laminar-allow.exe"; GetFileAttributesW(allow.c_str()) != INVALID_FILE_ATTRIBUTES)
          left = _wspawnl(_P_WAIT, allow.c_str(), L"laminar-allow", L"remove", nullptr);
      return lan::firewall(false) | (left ? 8 : 0); // 8: that service is still there
    }
    else if (a == "--missing")
      // For the app, before sharing starts. 1: the firewall keeps viewers out. 2: no drivers,
      // or not for us.
      return (lanToo && !lan::open(nullptr) ? 1 : 0) | (drivers::there() && displayOpens() ? 0 : 2);
    else if (a == "--bind" && i + 1 < argc)
      listen = argv[++i];
    else if (a == "--control")
      control = true;
    else if (a == "--view-only")
      viewOnly = true;
    else if (a == "--virtual")
      extended = true;
    else if (a == "--output" && i + 1 < argc) {
      outputSelected = true;
      index = std::stoul(argv[++i]);
    }
    else if (a == "--primary")
      primary = true;
    else if (a == "--beside" && i + 1 < argc) {
      beside = argv[++i];
      primary = noAudio = true;
    }
    else if (a == "--hevc")
      av1 = false;
    else if (a == "--install-mic")
      return ok(CoInitializeEx(nullptr, COINIT_MULTITHREADED)), Cable::find() || Cable::install() ? 0 : 1;
    else if (a == "--audio")
      audio = true;
    else if (a == "--no-audio")
      noAudio = true;
    else if (a == "--pair" && i + 1 < argc && isdigit(uint8_t(*argv[i + 1])))
      // The code that a new device shows, typed over SSH or in a session.
      return live_share_type_code(argv[i + 1], i + 2 < argc ? uint32_t(atoi(argv[i + 2])) : 0) == 1 ? 0 : 1;
    else if (a == "--list-viewers")
      listViewers = true;
    else if (a == "--remove-viewer" && i + 1 < argc)
      removeViewer = argv[++i];
    else if (a == "--pair" || a == "--pair-auto")
      ; // about a code of its own, in older start-up files
    else if (a == "--share")
      shared = forApp = true; // started by the Laminar app: pairing is on its This PC page
#ifdef FIXTURE
    else if (a == "--reel" && i + 1 < argc) {
      play = true;
      height = std::stoul(argv[++i]);
    } else if (a == "--window")
      window = true;
    else if (a == "--probe")
      probe = true;
    else if (a == "--quality")
      quality = true;
#endif
    else
      throw std::runtime_error("Usage: laminar.exe --bind LAN_IP:PORT "
                               "[--list-viewers | --remove-viewer ID] "
                               "[--primary | --output N] [--no-audio] [--view-only] "
                               "[--hevc] "
                               "[--share] [--lan | --lan-public] [--page PORT] | --firewall | --stop | --pair CODE");
  }
  // `--bind auto:PORT`, what the Laminar app starts: Tailscale's address when
  // Tailscale runs, with --lan this network's too, and always this PC itself.
  // The core follows them as they come and go (listen.rs), so none is needed yet.
  const bool follows = listen.rfind("auto:", 0) == 0;
  if (follows) listen = "127.0.0.1:" + listen.substr(5);
  // The app keeps the one address an earlier host was set to. Once this PC no
  // longer has it, Tailscale's is used, so moving the PC locks nobody out.
  std::string kept;
  if (auto colon = listen.rfind(':'); shared && !follows && colon != std::string::npos) {
    IN_ADDR ip{};
    std::string host = listen.substr(0, colon);
    if (InetPtonA(AF_INET, host.c_str(), &ip) == 1 && ip.S_un.S_addr && ip.S_un.S_un_b.s_b1 != 127) {
      kept = host;
      listen = "127.0.0.1" + listen.substr(colon);
    }
  }
  Settings s = {};
  const char *file = extended && play ? "virtual-test.dpapi"
                     : play           ? "test-lan.dpapi"
                                      : "phone.dpapi";
  // Open the log before anything can fail: under the logon task it is all that is ever seen.
  if (!listViewers && !play && live_reports(std::unique_ptr<Live, decltype(&live_free)>(live_new(1), live_free).get(), ".") < 1)
    throw std::runtime_error("The log can't be opened");
  std::unique_lock removing(listOnFile, std::defer_lock);
  if (removeViewer) removing.lock();
  if (!beside) vault(s, file, false);
  if (listViewers || removeViewer) {
    if (removeViewer) {
      if (live_remove_viewer(&s, removeViewer) != 1) return 1;
      vault(s, file, true);
    }
    char names[8192];
    if (live_viewers(&s, names) != 1) return 1;
    fputs(names, stdout);
    return 0;
  }
  // A stop asked of an earlier host that had no session must not end this one's.
  if (!beside) DeleteFileW(stopRequest().c_str());
  // While waiting for a viewer nothing else looks for a stop request.
  if (!beside) std::thread([] {
    for (;;) {
      Sleep(500);
      if (idleWait && DeleteFileW(stopRequest().c_str())) {
        fprintf(stderr, "Stop requested while waiting for a viewer\n");
        ExitProcess(0);
      }
    }
  }).detach();
  // The same defaults as every host: control, sound and a display at the
  // viewer's size, each with one way to turn it off. --control, --audio and
  // --virtual are still accepted. Diagnostics choose for themselves.
  if (!play && !probe) {
    control = true;
    audio = !noAudio;
    extended = extended || (!primary && !outputSelected);
  }
  audio = audio && !noAudio;
  control = control && !viewOnly;
  if ((control && (play || probe)) ||
      (extended && (primary || window || outputSelected || quality)) ||
      (primary && window) ||
      (window && !probe && !play) || (primary && play) || (probe && play) ||
      (quality && (!play || height != 1080)) ||
      (play && height != 1080 && height != 1440) ||
      (!probe && listen.empty()))
    throw std::runtime_error("Invalid options");
  if (!SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) &&
      !AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(),
                                    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2))
    throw std::runtime_error("Per-monitor DPI awareness required");
  std::atexit(DesktopInput::shutdown);
  ok(RoInitialize(RO_INIT_MULTITHREADED));
  if (play || probe)
    std::thread([] {
      Sleep(60000);
      ExitProcess(124);
    }).detach();
  if (!beside) {
    idleWait = true; // it can be stopped while it waits for Windows' Welcome or another host
    // Started by the sign-in. A device that got through now would read "asking for permission".
    for (int i = 0; i < 300 && welcoming(); ++i)
      Sleep(100);
    ccd::recover();
    settleDesktop();
    idleWait = false;
    SpeakerMute::recover();
    DefaultInput::putBack();
  }
  // Keep diagnostic capture separate from paired desktop policy.
  // No virtual display driver: share the real screen instead, and say so.
  if (extended && !probe && !play && !openVirtualDisplay()) {
    fprintf(stderr, "No virtual display driver: sharing this PC's screen\n");
    extended = false;
    primary = true;
  }
  const bool selectable = extended && !probe && !play;
  bool virtualScreen = extended;
#ifdef FIXTURE
  if (extended && !selectable && !openVirtualDisplay()) {
    virtualScreen = false;
    fprintf(stderr, "No supported driver. Using physical primary display.\n");
    primary = !play;
    window = play; // Never expose the desktop in a physical reel trial.
  }
#endif
  PhoneSession phone;
  auto &session = phone.session;
  auto &shepherd = phone.shepherd;
  Display display(play, height, index, primary || virtualScreen);
  if (display.refused)
    askLater([] { return idleWait.load(); }, [] {
      logged("The NVIDIA card encodes now, starting again\n");
      ExitProcess(1);
    });
  std::unique_ptr<capture::Source> source;
  HMONITOR monitor = nullptr;
  // again: a new capture during a session, which may wait only briefly.
  auto captureMonitor = [&](HMONITOR target, bool again = false) {
    monitor = target;
    source = std::make_unique<capture::Source>(monitor, nullptr, !session ? 0u : again ? 500u : 5000u);
    source->configure(display);
  };
  if (!virtualScreen && !window && !play) {
    DXGI_OUTPUT_DESC d = {};
    if (!primary)
      ok(display.output->GetDesc(&d));
    captureMonitor(beside ? monitors::find(beside, true) : primary ? MonitorFromPoint({0, 0}, MONITOR_DEFAULTTOPRIMARY) : d.Monitor);
  }
  auto grab = [&] { return source->next(display); };
#ifdef FIXTURE
  if (probe) {
    Serving serving;
    std::unique_ptr<DisplayAwake> awake;
    if (virtualScreen) {
      session = std::make_unique<ccd::Transaction>();
      captureMonitor(session->attach(GUID{}, 1920, 1080, 60, false));
    } else
      awake = std::make_unique<DisplayAwake>();
    if (audio) {
      Loopback a(false);
    }
    DXGI_OUTPUT_DESC d = {};
    if (monitor) {
      MONITORINFO info{};
      info.cbSize = sizeof(info);
      if (!GetMonitorInfoW(monitor, &info))
        throw std::runtime_error("test monitor");
      d.DesktopCoordinates = info.rcMonitor;
    } else {
      ok(display.output->GetDesc(&d));
    }
    HWND patch = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, L"STATIC",
                                 L"Laminar capture check", WS_POPUP | WS_VISIBLE,
                                 d.DesktopCoordinates.left + 8, d.DesktopCoordinates.top + 8, 256,
                                 128, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!patch)
      throw std::runtime_error("test window");
    if (window) {
      source = std::make_unique<capture::Source>(nullptr, patch);
      source->configure(display);
    }
    // Local diagnostics only. Never open a socket or persist pixels.
    unsigned received = 0;
    auto begin = live_clock();
    for (int i = 0; i < 150 && !interrupted; i++) {
      HDC dc = GetDC(patch);
      RECT r = {0, 0, 256, 128};
      FillRect(dc, &r, (HBRUSH)GetStockObject(DKGRAY_BRUSH));
      r.left = (i * 3) % 240;
      r.right = r.left + 16;
      FillRect(dc, &r, (HBRUSH)GetStockObject(LTGRAY_BRUSH));
      ReleaseDC(patch, dc);
      if (grab()) {
        if (!received && !window) {
          std::vector<uint8_t> sample(display.w * display.h * 4 + 65536);
          uint8_t qp;
          VideoSettings options{};
          options.max_qp = 48;
          options.pts = live_clock();
          options.hz = 60;
          options.bps = 3240000;
          options.reset = true;
          options.generation = 1;
          auto n = Display::encode(&display, display.w, display.h, av1, &options,
                                   sample.data(), sample.size(), &qp);
          if (!n || n > sample.size())
            throw std::runtime_error("encoder probe");
        }
        ++received;
      }
      Sleep(15);
    }
    DestroyWindow(patch);
    source.reset();
    phone.disconnect();
    fprintf(stderr, "Capture acquired %u frames in %.2f seconds\n", received,
            (live_clock() - begin) * 1.e-9);
    if (received)
      return 0;
    throw std::runtime_error("No desktop frame");
  }
  if (play)
    display.load();
#endif
  s.width = display.w;
  s.height = display.h;
  s.scale = 1;
  s.mirror = !virtualScreen;
  bool first = !s.length;
  std::unique_ptr<Live, decltype(&live_free)> live(live_new(1), live_free);
  if (!play && live_reports(live.get(), ".") < 1)
    throw std::runtime_error("The log can't be opened");
  note("Encoder: %s\n", display.said.c_str());
  // A virtual display can be drawn at 200%: a viewer that asks for 2x (a
  // phone's sharp text) then sends its size in pixels and scale 2. The
  // host's own screen is never scaled (scale arrives as 1 there).
  if (virtualScreen && !play) live_desktop_scale(live.get(), 2);
  av1 &= display.av1; // D3D12 codes HEVC only here
  fprintf(stderr, control ? "Control enabled. Windows blocks elevated apps and UAC. "
                          : "View only. ");
  if (!listen.empty())
    fprintf(stderr, "Listening %s\n", follows           ? "wherever this PC is reachable"
                                       : kept.size() ? kept.c_str()
                                                     : listen.c_str());
  if (lanToo && !listen.empty())
    live_listen_lan(live.get(), 1, lan::allow);
  if (follows)
    live_listen_tailnet(live.get(), 1);
  if (kept.size() && live_listen_kept(live.get(), kept.c_str()) != 1)
    throw std::runtime_error("--bind: not a private or Tailscale address");
  std::unique_ptr<Advertisement> service;
  if (!beside) service = std::make_unique<Advertisement>(live.get(), s, listen, kept, lanToo);
  pairingsFile = file;
  letsIn = control;
  live_pairing(live.get(), beside ? +[](int32_t event, const char *, uint32_t) { return event ? 0 : 1; } : pairing, 1);
  if (shared) {
    if (!share::serve(live.get(), audio, page)) {
      forApp = false; // the other one is fine
      throw std::runtime_error("Sharing is already running");
    }
    remove(whyNot);
    live_pairing(live.get(), [](int32_t e, const char *t, uint32_t) {
      auto &sh = share::state();
      if (e == 6) return sh.allowed() ? letIn(t) : 0;
      return sh.pairing(e);
    },
                 1);
    share::state().micCheck = [] {
      // Called on the pipe's thread.
      (void)CoInitializeEx(nullptr, COINIT_MULTITHREADED);
      return Cable::find() != nullptr;
    };
    share::state().mic = Cable::find() != nullptr;
    share::state().display = virtualScreen;
    if (lanToo && !listen.empty()) {
      share::state().firewallCheck = [] { return lan::open(nullptr); };
      share::state().watchFirewall();
    }
    share::state().removeNow = [] {
      // The wait has its own copy of the list. A device that connects is
      // checked against the file (live_settle_pairings) before it is served.
      Settings onFile = {};
      takeRemovals(onFile, true);
    };
    share::state().list(s, "");
  }
  if (!beside && !play && !probe) {
    publishLogin(s);
    std::thread(watchLogin).detach();
  }
  Adapter adapter{};
  if (control) adapter.inject = WindowsIO::inject;
  if (control && !beside) {
    const char *why = "";
    if (pads::connect(&why)) {
      share::state().pads = true;
      adapter.controller = WindowsIO::pad;
      adapter.playing = [] { return playing(); };
    } else {
      fprintf(stderr, "Controllers unavailable: %s\n", why);
      adapter.playing = [] { return false; };
    }
  }
  if (!play) adapter.cursor = WindowsIO::report;
  // A permission prompt takes the screen and input as the lock screen does:
  // viewers show the computer as locked until someone answers it.
  adapter.locked = [] { return locked() || asking(); };
  adapter.asking = [] { return !locked() && asking(); };
  adapter.admin_front = DesktopInput::adminFront;
  DesktopInput::promptUp = [] {
    // Also checked on every move. Ask about our desktop without opening another.
    BOOL receives = FALSE;
    return GetUserObjectInformationW(GetThreadDesktop(GetCurrentThreadId()), UOI_IO, &receives, sizeof receives, nullptr)
               ? !receives : !inputDesktopOurs();
  };
  adapter.surface = Display::encode;
  live_adapter(live.get(), adapter);
  if (control && !play && !probe && !beside)
    live_apps({[](char *out, size_t size) { return apps::list(out, size); }, apps::show, apps::again, apps::back});
  if (selectable || beside) live_monitors(monitors::tell);
  if (beside) {
    live_screens(live.get(), 2);
    if (live_beside_serve(live.get(), &s, [] {
          if (idleWait) ExitProcess(0);
          interrupted = true;
        }) < 0)
      return 1;
  } else {
    live_recognizer(live.get(), nullptr);
    if (selectable)
      live_beside(control ? "--bind\n%at\n--beside\n%monitor" : "--bind\n%at\n--beside\n%monitor\n--view-only", [](Settings *s) {
        try {
          vault(*s, pairingsFile, false);
          return true;
        } catch (const std::exception &e) {
          fprintf(stderr, "Pairings unreadable: %s\n", e.what());
          return false;
        }
      });
  }
  // Devices removed on the app's This PC page. Forgotten at once, so they
  // can't take over. Whether that took the connected viewer `id` along: by
  // itself, or with the device that let it in. Its session ends then.
  auto removedNow = [&](const std::string &id) {
    if (!takeRemovals(s, false)) {
      // Not written yet, but this one goes all the same.
      auto &sh = share::state();
      std::lock_guard l(sh.m);
      return sh.removals.count(id) != 0;
    }
    live_pairings(live.get(), &s);
    char names[8192] = {};
    Settings copy = s;
    return live_viewers(&copy, names) != 1 || ("\n" + std::string(names)).find("\n" + id) == std::string::npos;
  };
  Pairings pairings{file};
  uint64_t pairingsChecked = 0;
  std::string current; // the connected viewer's id, when sharing
  // How long the display outlives a session that ended without the viewer
  // leaving on purpose (live_left).
  ULONGLONG keepUntil = 0;
  auto waits = [&](bool now) {
    std::lock_guard l(share::state().m);
    share::state().waiting = now;
  };
  // What a capture or encoder threw ends the session. The viewer dials again at
  // once, or later if a permission prompt is up. A locked PC asks for nothing: Windows
  // refuses display changes only while it shows its password page, which goes by itself.
  ULONGLONG failedAt = beside ? GetTickCount64() : 0; // a further monitor has a new host for each dial
  bool failedAgain = false;
  std::string failedFor; // the viewer whose session failed
  // Whoever was disconnected or removed on This PC in that moment is told so: it doesn't
  // dial again, and its further monitors end too. Says whether that was it.
  auto failed = [&] {
    const ULONGLONG now = GetTickCount64();
    failedAgain = failedAt && now - failedAt < 10000;
    failedAt = now;
    failedFor = current;
    // Its next dial goes to another host, so the pause comes before this one says that it ended.
    for (int i = 0; beside && failedAgain && !interrupted && i < 20; ++i) Sleep(100);
    const bool removed = shared && removedNow(current), prompt = askingNow();
    const bool asked = share::state().disconnect.exchange(false); // last: the others can take a moment
    live_end(live.get(), removed ? 3 : asked ? 2 : prompt ? 5 : 4);
    return asked || removed;
  };
  // After a second failure in a row: 2 s before the next dial is taken, so a start
  // that always fails doesn't go round without a pause.
  auto pause = [&] {
    if (!std::exchange(failedAgain, false)) return;
    note("Failed twice within 10 s: waiting 2 s\n");
    idleWait = !session; // with a kept display the watcher would leave it behind
    for (int i = 0; i < 20; ++i) {
      if (interrupted || (session && DeleteFileW(stopRequest().c_str()))) {
        fprintf(stderr, "Stop requested during a pause\n");
        phone.disconnect();
        if (ccd::Stay<>::last.joinable()) ccd::Stay<>::last.join(); // ExitProcess would end it early
        ExitProcess(0);
      }
      Sleep(100);
    }
    idleWait = false;
  };
  for (;;) {
    waits(true);
    // Those asked for as the last session ended.
    if (shared) share::state().removeNow();
    pause(); // a device removed meanwhile goes at once, as while waiting for a dial
    if (!beside) pairings.reload(s, nullptr);
    const Settings before = s;
    const char *address = listen.c_str();
    auto negotiate = [&] {
      if (selectable) {
        s.phone_session = 1;
        if (session) {
          auto physical = session->primarySize();
          s.width = physical.width;
          s.height = physical.height;
        } else {
          s.width = GetSystemMetrics(SM_CXSCREEN);
          s.height = GetSystemMetrics(SM_CYSCREEN);
        }
      }
      bool cable = !play && !beside && Cable::find();
      live_microphone(live.get(), cable ? 2 : 0);
      if (shared) share::state().mic = cable;
#ifndef FIXTURE
      if (control && !play && !beside && live_clipboard(live.get(), nullptr) < 0) fprintf(stderr, "No clipboard\n");
#endif
      auto open = [&] { return live_open(live.get(), address, "", "", "", &s); };
      // Waiting with nothing to put back: a stop request ends the host at
      // once (the watcher thread), instead of restart.ps1 forcing it.
      struct Idle {
        Idle() { idleWait = true; }
        ~Idle() { idleWait = false; }
      };
      if (!session) {
        Idle idle;
        return open();
      }
      // A refused dial doesn't restart the time left from the last session.
      // A stop request meanwhile puts the display back and ends the host.
      auto reconnect = std::async(std::launch::async, open);
      while (reconnect.wait_for(std::chrono::milliseconds(250)) != std::future_status::ready) {
        if (DeleteFileW(stopRequest().c_str())) {
          fprintf(stderr, "Stop requested while keeping the display: putting it back\n");
          phone.disconnect();
          if (ccd::Stay<>::last.joinable()) ccd::Stay<>::last.join(); // ExitProcess would end it early
          ExitProcess(0);
        }
        // Even with the real monitors on, the prompt may be on the kept
        // primary display. Remove it on time. disconnect waits if restore fails.
        if (GetTickCount64() >= keepUntil) {
          phone.disconnect();
          Idle idle;
          return reconnect.get();
        }
      }
      return reconnect.get();
    };
    while (negotiate() < 1) {
      if (beside && !live_listening(live.get())) return 0; // nobody came
      phone.disconnect();
      if (!first && listen.empty())
        return 1;
      Sleep(500);
      if (!beside) pairings.reload(s, nullptr);
    }
    // live_open waited with its own copy of the list. What is on file counts: a
    // viewer removed meanwhile never connects, one let in meanwhile stays, and a
    // new pairing adds only itself.
    // A file that can't be read or a check that fails refuses this session:
    // never carry on with the list from before the wait.
    waits(false);
    std::unique_lock one(listOnFile);
    if (!beside) try {
      Settings onFile = before;
      onFile.length = 0;
      vault(onFile, file, false);
      if (live_settle_pairings(live.get(), &s, &onFile) < 1) throw std::runtime_error("settle failed");
      if (live_pairings(live.get(), &s) > 0 && live_new_pairing(live.get())) {
        vault(s, file, true);
        publishLogin(s);
        first = false;
      }
    } catch (const std::exception &e) {
      fprintf(stderr, "Pairings not read or saved after the wait, session refused: %s\n", e.what());
      s = before;
      pairings.seen = {};
      live_close(live.get());
      continue;
    }
    if (live_pairings(live.get(), &s) < 1) {
      fprintf(stderr, "Refused a viewer removed while waiting\n");
      live_end(live.get(), 3);
      live_close(live.get());
      continue;
    }
    one.unlock();
    const bool physical = selectable && !s.phone_session;
    const bool waitingForAdmin = virtualScreen && !physical && live_waiting_for_admin(live.get());
    // A retry while Windows asks mustn't flash Connected in the app.
    if (shared && !waitingForAdmin) {
      // Removals made while no one was connected: the viewer that just
      // authenticated is listed first; if it was removed, end it now.
      auto &sh = share::state();
      char names[8192] = {};
      Settings copy = s;
      std::string contact = live_viewers(&copy, names) == 1 ? std::string(names).substr(0, std::string(names).find('\n')) : "";
      std::string id = contact.size() >= 18 ? contact.substr(0, 16) : "", who = contact.size() >= 18 ? contact.substr(18) : "";
      current = id;
      if (removedNow(id)) {
        live_end(live.get(), 3);
        live_close(live.get());
        phone.disconnect();
        sh.list(s, "");
        continue;
      }
      // Disconnect, pressed while the link of a failed session was still closing: meant for
      // this viewer, which has only dialled again by itself.
      if (sh.disconnect.exchange(false) && id == failedFor && GetTickCount64() - failedAt < 30000) {
        live_end(live.get(), 2);
        live_close(live.get());
        phone.disconnect();
        sh.list(s, "");
        continue;
      }
      {
        std::lock_guard l(sh.m);
        sh.state = "streaming";
        sh.viewer = who;
        sh.viewerId = id;
        sh.controlling = control;
        sh.stats = std::to_string(s.width) + "\u00d7" + std::to_string(s.height);
      }
      sh.list(s, id);
    }
    Serving serving;
    std::unique_ptr<DisplayAwake> awake;
    std::unique_ptr<Player> player;
    unsigned movieW = 0, movieH = 0;
    std::atomic<bool> disconnected = false;
    bool endedHere = false; // Disconnect, or the device was removed: it doesn't come back
    // While a permission prompt is up, Windows refuses display changes:
    // end only this session, with a reason the viewer shows, and keep
    // serving. The viewer dials again later.
    auto refuseForPrompt = [&](const char *why) {
      // Once for the viewer that dials on, not at every dial.
      static ULONGLONG last = 0;
      if (!last || GetTickCount64() - last > 10000)
        logged("Session refused: %s while a permission prompt is up\n", why);
      last = GetTickCount64();
      live_end(live.get(), 5);
      live_close(live.get());
      if (shared) {
        auto &sh = share::state();
        {
          std::lock_guard l(sh.m);
          sh.state = "ready";
          sh.viewer.clear();
          sh.viewerId.clear();
          sh.stats.clear();
        }
        sh.list(s, "");
      }
    };
    // A capture that won't start ends this session, not the host: the
    // displays go back, the host keeps listening and the viewer dials again.
    // (Windows can refuse a new display for over a second, 22 Dec 2026.)
    try {
    if (waitingForAdmin) {
      refuseForPrompt("waiting for administrator permission");
      continue;
    }
    // A locked PC's password page refuses a new display too. Without this the viewer
    // had no picture for 6 s at each try. A kept display needs none.
    if (virtualScreen && !physical && !session && sessionLocked() && !inputDesktopOurs())
      throw std::runtime_error("the locked PC shows its password page");
    const bool prompt = (session || (virtualScreen && !physical)) && askingNow();
    if (prompt) {
      // Decide before switching to a real monitor or changing isolation:
      // both would first tear down the kept display.
      if (!session || physical || GetTickCount64() >= keepUntil) {
        refuseForPrompt("before attaching");
        continue;
      }
    } else if (physical) {
      phone.disconnect();
      display.hz = 60;
      char wanted[256] = {};
      live_showing(live.get(), wanted);
      captureMonitor(beside ? monitors::find(beside, true) : monitors::find(wanted));
      MONITORINFO at{sizeof(at), {}, {}, 0};
      if (GetMonitorInfoW(monitor, &at))
        fprintf(stderr, "Showing this PC's monitor at %ld,%ld\n", at.rcMonitor.left, at.rcMonitor.top);
      if (display.w != s.width || display.h != s.height)
        throw std::runtime_error("The monitor changed during negotiation");
    } else if (virtualScreen && session &&
               ((session->lost() && !prompt) || session->isolation() != (selectable && s.phone_session == 2))) {
      // A kept display can't switch between alone and beside the real monitors, and one that
      // Windows has lost doesn't come back: put everything back, then start again.
      phone.disconnect();
      monitors::hold(true);
      session = std::make_unique<ccd::Transaction>();
    } else if (virtualScreen && !session) {
      monitors::hold(true);
      session = std::make_unique<ccd::Transaction>();
    }
    live_surface(live.get(), &display, av1, &movieW, &movieH);
    if (session) {
      const int game = live_game(live.get(), -1);
      display.hz = game == 120 ? 120 : 60;
      // The virtual screen refreshes at 240 while we send 60 to a desktop viewer: what answers a
      // key or the mouse is drawn after 4 ms at most, not 17. And a 60 a second film in a browser
      // on a 60 Hz screen loses a picture whenever it slips past a refresh
      // (558 of 600 drawn on the Windows PC, 598 at 120). A game asked at 60 keeps a 60 Hz screen, so its
      // vertical sync draws no pictures that nobody sees. LAMINAR_SCREEN_HZ sets it by hand.
      const char *asked = getenv("LAMINAR_SCREEN_HZ");
      // A full-screen game already in front keeps the viewer's rate too. Only checked as the
      // session begins: a game started later runs on the faster screen.
      const bool full = !prompt && fullScreen();
      // Tried on the Windows PC at 3440x1440: film page 600 of 600 drawn (558 at 60 Hz).
      const unsigned preferred = asked && atoi(asked) >= 30 ? unsigned(atoi(asked)) : game || full ? 60u : 240u;
      // A prompt can hide the foreground game. The paired display ID includes
      // the rate, so check the viewer against the mode we actually kept.
      display.screenHz = prompt ? session->screenHz() : std::max(display.hz, preferred);
      note("Screen at %u Hz for a stream at %u%s\n", display.screenHz, display.hz, full ? " (a full-screen program is in front)" : "");
      GUID guid{};
      const bool alone = selectable && s.phone_session == 2;
      const unsigned want = s.scale >= 2 ? 200 : 100;
      bool identified = live_display_id(&s, display.screenHz, reinterpret_cast<uint8_t *>(&guid)) == 1;
      HMONITOR kept = nullptr;
      if (prompt) {
        if (identified) kept = session->kept(guid, s.width, s.height, display.hz, alone);
        if (!kept || !scale::fit(kept, want, false)) {
          refuseForPrompt("before attaching");
          continue;
        }
        logged("Resuming the kept display during a permission prompt\n");
      }
      // Don't stall ICE and clock sync while Windows enumerates the
      // new display. Initialize NVENC at the first measured rate.
      session->leave(false);
      auto attach = std::async(std::launch::async, [&] {
        if (!identified)
          throw std::runtime_error("Missing paired display identity");
        return kept ? kept : session->attach(guid, s.width, s.height, display.screenHz, !play, alone);
      });
      auto warm = std::async(std::launch::async, [&] {
        display.w = s.width;
        display.h = s.height;
        display.frame = display.texture(display.w, display.h);
      });
      auto pending = [](auto &job) {
        return job.wait_for(std::chrono::milliseconds(1)) != std::future_status::ready;
      };
      while (!interrupted && (pending(attach) || pending(warm))) {
        if (live_step(live.get()) < 0) {
          disconnected = true;
          break;
        }
      }
      session->leave(disconnected || interrupted);
      warm.get();
      HMONITOR attachedMonitor = nullptr;
      try {
        attachedMonitor = attach.get();
      } catch (const std::exception &e) {
        if (!asking())
          throw;
        fprintf(stderr, "Attach failed: %s\n", e.what());
        refuseForPrompt("attach failed");
        phone.disconnect();
        continue;
      }
      if (!disconnected && !interrupted) {
        // Windows may refuse the new display's capture for seconds. The wait goes on
        // beside the session, as attach does: a viewer that hears nothing for 5 s
        // takes the host for gone and dials again (23 Dec 2026, a Mac viewer to
        // the Windows PC: two dials, the monitors dark for one that had left).
        // The display is looked up anew at every try. Stop retrying as soon as the viewer leaves.
        auto itemJob = std::async(std::launch::async, [&, attachedMonitor] {
          return std::make_unique<capture::Source>(
              attachedMonitor, nullptr, 15000u,
              [&] {
                if (disconnected || interrupted)
                  throw std::runtime_error("the viewer left while Windows refused the capture");
                session->stayAlone();
                return session->monitorNow();
              },
              ABI::Windows::Graphics::SizeInt32{int(s.width), int(s.height)});
        });
        while (!interrupted && !disconnected && pending(itemJob)) {
          if (live_step(live.get()) < 0)
            disconnected = true;
        }
        // On disconnect the future joins at the end of this block and drops the item.
        if (!disconnected && !interrupted) source = itemJob.get();
      }
      if (!disconnected && !interrupted) {
        monitor = source->monitor;
        source->configure(display);
        // Ours alone: 200% for a dense viewer, else 100%, since Windows
        // remembers a display's scaling by its identity. A Mac sends its size
        // in pixels with scale 2, a phone its points doubled (Hello::scaled):
        // both see text as large as on their own desktop, as the Mac and Linux
        // hosts draw it. The display goes with the session; this PC's own
        // monitors are never scaled.
        if (!kept) {
          unsigned got = scale::get(monitor);
          if (got != want)
            got = scale::fit(monitor, want, true);
          if (!got)
            fprintf(stderr, "Could not set the virtual display's scaling\n");
          else
            note(got == want ? "Virtual display at %u%%\n" : "Virtual display at %u%%, the most Windows allows at this size\n", got);
        }
        if (selectable) {
          if (shepherd)
            shepherd->resized(monitor);
          else
            shepherd = std::make_unique<Shepherd>(monitor, *session);
        }
        if (display.w != s.width || display.h != s.height)
          throw std::runtime_error("WGC and negotiated display sizes differ");
      } else if (disconnected && shepherd && attachedMonitor) {
        // Or it forgets the windows it moved, and the next size doesn't fit them.
        shepherd->resized(attachedMonitor);
      }
    } else if (!play || window) {
      if (!source && !window)
        captureMonitor(monitor);
      awake = std::make_unique<DisplayAwake>();
    }
    } catch (const std::exception &e) {
      if (play || !(virtualScreen || !listen.empty()))
        throw;
      logged("Session ended: the capture didn't start: %s\n", e.what());
      failed();
      live_close(live.get());
      source.reset();
      display.encoder.reset();
      display.d3d12.reset();
      display.software.reset();
      phone.disconnect();
      if (shared) {
        auto &sh = share::state();
        {
          std::lock_guard l(sh.m);
          sh.state = "ready";
          sh.viewer.clear();
          sh.viewerId.clear();
          sh.stats.clear();
        }
        sh.list(s, "");
      }
      continue;
    }
    if (quality && live_quality(live.get(), "source.bin") < 1)
      return 1;
    std::unique_ptr<Loopback> sound;
    std::unique_ptr<Cable> mic;
    std::unique_ptr<Listeners> apps;
    DefaultInput defaults;
    std::unique_ptr<SpeakerMute> mute;
    std::unique_ptr<ccd::Guard> pointerGuard;
    std::unique_ptr<DesktopInput> input;
    pads::Pads controllers;
    uint64_t start = 0, next = 0;
    unsigned count = 0, captured = 0;
    display.pending = false; // the last session's picture
    uint64_t phase = 0;
    Cursor cursor;
    Boost boost(display);
    bool reelFinished = false;
    WindowsIO io;
    io.running = [&] {
      if (interrupted) return false;
      // The viewer is told why, so it doesn't dial straight back.
      if (share::state().disconnect.exchange(false)) {
        endedHere = true;
        live_end(live.get(), 2);
        return false;
      }
      if (shared && removedNow(current)) {
        endedHere = true;
        live_end(live.get(), 3);
        return false;
      }
      if (session) session->check(), session->stayAlone();
      if (shepherd) shepherd->pump();
      apps::pump(shepherd.get(), monitor);
      return true;
    };
    auto heard = [&] { return shared ? share::state().audio.load() : audio; };
    uint64_t soundAgain = 0; // when to try the speakers next, after they couldn't be opened
    auto startSound = [&] {
      try {
        sound = std::make_unique<Loopback>(play);
      } catch (const std::exception &e) {
        // No speakers, or they can't be opened: the session goes on without sound.
        if (!soundAgain) fprintf(stderr, "No sound: %s. Trying again every 5 s\n", e.what());
        soundAgain = live_clock() + 5000000000ull;
        return;
      }
      soundAgain = 0;
      // By default the session is heard only on the viewer: mute the
      // speakers here until it ends, unless the viewer asked to keep them.
      if (!play && live_speakers(live.get(), -1) == 0)
        mute = std::make_unique<SpeakerMute>();
    };
    io.ready = [&] {
      if (control) {
        if (!session && !beside)
          pointerGuard = std::make_unique<ccd::Guard>(true);
        input = std::make_unique<DesktopInput>(monitor);
      }
      if (heard()) startSound();
      if (live_microphone(live.get(), -1)) mic = std::make_unique<Cable>();
      if (live_mic_use(live.get(), -1) >= 0) apps = std::make_unique<Listeners>();
      if (session && play) {
        player = std::make_unique<Player>(display, monitor);
        source->start(display.device.Get());
      } else if (window) {
        player = std::make_unique<Player>(display);
        source = std::make_unique<capture::Source>(nullptr, player->window);
        if (source->size.Width != int(display.w) || source->size.Height != int(display.h))
          throw std::runtime_error("test window geometry");
        source->start(display.device.Get());
      }
      start = next = live_clock();
      boost.touched(start);
      return bool(input);
    };
    io.input = [&](Action action) {
      if (interrupted || !input) return false;
      if (action.kind == 10) {
        if (shepherd) shepherd->active();
        return false;
      }
      if (!input->apply(action)) return false;
      boost.touched(live_clock());
      if (source) {
        bool stroke = action.kind == 8 || (action.kind == 1 && (action.x || action.y));
        source->tail.input(action.kind, live_clock(), stroke && input->dragging());
      }
      if (action.kind == 1 || action.kind == 8) input->report(live.get());
      return true;
    };
    io.controller = [&](Pad p) {
      controllers.sample(p);
      return true;
    };
    io.cursor = [&](bool position) {
      cursor.report(live.get(), monitor, position, input.get());
      return true;
    };
    bool seated = false;
    io.service = [&](uint64_t now) {
      // Only the main stream, after live_host_run has granted control.
      if (!seated && input && !beside) {
        seated = true;
        if (Foreground::ordinaryHost()) live_login_display(live.get(), reinterpret_cast<uintptr_t>(monitor));
      }
      boost.pump(now);
      if (now - pairingsChecked > 1000000000ull) {
        pairingsChecked = now;
        if (!beside) pairings.reload(s, live.get());
        if (!beside && DeleteFileW(stopRequest().c_str())) {
          fprintf(stderr, "Stop requested: ending the session as restarting\n");
          interrupted = true;
          return -1;
        }
      }
      controllers.service([&](Feel f) { deliver(live.get(), f); });
      if (!heard()) {
        if (sound) mute.reset(), sound.reset();
        soundAgain = 0;
      } else if (!sound && now >= soundAgain) startSound();
      if (sound)
        sound->pump(live.get());
      if (mic) mic->pump(live.get());
      if (apps) live_mic_use(live.get(), apps->on);
      if (mic) defaults.follow(live_mic_wanted(live.get()) == 1);
      if (player && grab()) {
        display.submit(live.get(), source->stamp, -2, count <= 90);
        captured++;
      }
      display.check(live.get());
      if (now >= next) {
        if (play) {
          if (count < 450) {
            // Pre-roll under a separate scene so signalling, clock sync,
            // first paint and codec initialization precede the scored reel.
            if (player)
              player->present(display, (count + 270) % 360);
            else
              display.submit(live.get(), now, (count + 270) % 360, count < 90);
            ++count;
            next = start + count * 1000000000ull / 60;
          } else if (now - start > 9000000000ull) {
            reelFinished = true;
            return -1;
          }
        } else if (display.waiting(now, 1000000000ull / display.hz)) {
          // An encode is running: look again in a moment. The picture taken then is the newest,
          // and the card copies none that would wait behind it.
          next = now + 1000000;
        } else {
          if (grab()) {
            bool changed = display.submit(live.get(), source->stamp, -1);
            source->picked(changed);
            count++;
            const auto interval = 1000000000ull / display.hz;
            if (phase == 0)
              phase = start;
            // After a quick second look, now can still be before phase.
            if (now >= phase)
              phase += ((now - phase) / interval + 1) * interval;
            // A screen faster than the stream: the next look comes one interval after this
            // picture was drawn, so what we take is a fresh refresh, not one up to 8 ms old.
            // But hardly sooner than an interval after this look: a game at 80 on a screen at 240
            // would otherwise have each of its pictures sent.
            if (display.screenHz > display.hz && source->stamp + interval > now)
              phase = std::max(source->stamp + interval + 500000, now + interval - 500000);
            // Nothing new in it: look again soon, so the real answer to an input doesn't wait.
            next = changed ? phase : now + 1000000;
          } else {
            if (!count && now - start > 5000000000ull)
              throw std::runtime_error(
                  "No frames. Check display power and try --primary");
            // Windows closed the monitor's capture item: a new one for it.
            if (source->lost && monitor) {
              note("Capture started again on the same monitor\n");
              unsigned w = display.w, h = display.h;
              captureMonitor(monitor, true);
              // Session and encoder keep the size they began with.
              if (display.w != w || display.h != h)
                throw std::runtime_error("Capture size changed, reconnect");
            }
            next = now + 1000000;
          }
        }
      }
      return !play && next > now + 800000 ? 1000 : 0;
    };
    // Whatever a session's capture or encoder throws ends that session,
    // not the host: it keeps listening and the viewer dials again.
    try {
      // live_host_run clears live_left on entry. Keep the negotiation's reason.
      if (!disconnected) io.run(live.get());
    } catch (const std::exception &e) {
      if (play)
        throw;
      logged("Session ended: %s\n", e.what());
      input.reset(); // held keys go up now, also when failed() waits
      if (failed()) endedHere = true;
    }
    if (seated) live_login_display(live.get(), 0);
    mute.reset();
    input.reset();
    pointerGuard.reset();
    if (player) {
      note("presented %u frames\n", count);
      count = captured;
    }
    note("submitted %u frames\n", count);
    bool resizing = shepherd && !interrupted && live_reconfigure(live.get());
    // The viewer left on purpose (1): everything goes back at once. A lost
    // link (0) or a takeover (2) keeps the display, so a quick reconnect or
    // the new viewer moves nothing but its size. Same on every host.
    int left = endedHere ? 1 : live_left(live.get()); // as on the Mac
    // Ctrl-C or a stop request (an install or restart): the viewer dials
    // again at once instead of waiting out its timeout.
    // A further monitor ends with the first one.
    if (interrupted) live_end(live.get(), beside ? 2 : 4);
    live_close(live.get());
    // Save the rate onto the list as it is on file now: our copy may still
    // hold a viewer removed during the session.
    if (!beside) {
      Settings onFile = s;
      onFile.length = 0;
      std::lock_guard one(listOnFile);
      try {
        vault(onFile, file, false);
        if (onFile.length) {
          s = onFile;
          if (live_save_rate(live.get(), &s) == 1) vault(s, file, true);
        }
      } catch (const std::exception &e) {
        fprintf(stderr, "Pairings unreadable, rate not saved: %s\n", e.what());
      }
    }
    bool done = (!virtualScreen && listen.empty()) || reelFinished || interrupted;
    // Hinge, orientation and game-rate changes are authenticated reconnects.
    // Preserve the Rust session inventory, releasing all per-mode resources.
    source.reset();
    player.reset();
    display.encoder.reset();
    display.d3d12.reset();
    display.software.reset();
    // A lost viewer is waited for KEEP_MS from its last sign of life, not
    // from when the session noticed.
    uint64_t silent = live_silent_ms(live.get());
    unsigned wait = left == 0 ? unsigned(silent < KEEP_MS ? KEEP_MS - silent : 0) : KEEP_MS;
    bool kept = session && !interrupted && !done && (resizing || (left != 1 && wait >= 1000));
    if (kept) {
      unsigned keep = resizing ? KEEP_MS : wait;
      keepUntil = GetTickCount64() + keep;
      if (shepherd) shepherd->beforeDisplayChange();
      fprintf(stderr, "Keeping the display for %u ms (%s)\n", keep,
              resizing ? "resize" : left == 2 ? "takeover" : "link lost");
    } else
      phone.disconnect();
    if (shared) {
      auto &sh = share::state();
      {
        std::lock_guard l(sh.m);
        sh.state = "ready";
        sh.viewer.clear();
        sh.viewerId.clear();
        sh.stats.clear();
      }
      sh.list(s, "");
    }
    if (done)
      return count || interrupted ? 0 : 1;
  }
} catch (const std::exception &e) {
  // Under the logon task stderr goes nowhere: the log keeps it too.
  logged("Fatal: %s\n", e.what());
  if (forApp)
    if (FILE *f = fopen(whyNot, "w")) {
      fputs(e.what(), f);
      fclose(f);
    }
  return 1;
}
