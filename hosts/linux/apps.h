// One program for a viewer who picked it under "Start in": its front window comes
// forward and fills the viewer's screen, maximized as a person would do it. Needs a
// window manager; without one the list is empty. Included by main.cpp.
#pragma once
#include "windows.h"
#include <dlfcn.h>
#include <filesystem>
#include <fstream>
#include <map>
#include <mutex>
#include <sstream>
#include <string>

struct OneApp {
  Display *d;
  Windows windows{d};
  Window root = DefaultRootWindow(d);
  std::mutex mutex; // the list for a viewer that asks, core's thread and Home's use this
  // On a window we filled: how it was. There it outlives a crash of the host, and
  // Home puts the window back when it starts.
  Atom mark = windows.atom("_LAMINAR_FILLED");
  Atom wide = windows.atom("_NET_WM_STATE_MAXIMIZED_HORZ"), high = windows.atom("_NET_WM_STATE_MAXIMIZED_VERT");
  Atom hidden = windows.atom("_NET_WM_STATE_HIDDEN"), whole = windows.atom("_NET_WM_STATE_FULLSCREEN");
  enum { Wide = 1, High = 2, Small = 4 };
  std::map<std::string, std::string> names; // from the menu's entries, by window class
  explicit OneApp(Display *display) : d(display) {}

  unsigned state(Window w) {
    unsigned s = 0;
    for (auto a : windows.list(w, windows.atom("_NET_WM_STATE"), XA_ATOM)) s |= a == wide ? +Wide : a == high ? +High : a == hidden ? +Small : 0;
    return s;
  }
  bool has(Window w, Atom a) {
    auto all = windows.list(w, windows.atom("_NET_WM_STATE"), XA_ATOM);
    return std::count(all.begin(), all.end(), a) > 0;
  }
  // As the X server knows it, 0 if it can't say.
  long asked(XID client) {
    struct Spec { XID client; unsigned mask; };
    struct Id { Spec spec; long length; void *value; };
    static auto lib = dlopen("libXRes.so.1", RTLD_NOW | RTLD_LOCAL);
    static auto query = reinterpret_cast<int (*)(Display *, long, Spec *, long *, Id **)>(lib ? dlsym(lib, "XResQueryClientIds") : nullptr);
    static auto number = reinterpret_cast<pid_t (*)(Id *)>(lib ? dlsym(lib, "XResGetClientPid") : nullptr);
    static auto drop = reinterpret_cast<void (*)(long, Id *)>(lib ? dlsym(lib, "XResClientIdsDestroy") : nullptr);
    long found = 0, n = 0;
    Id *ids = nullptr;
    Spec spec{client, 2}; // its process
    if (query && number && drop && !query(d, 1, &spec, &n, &ids) && ids) {
      for (long i = 0; i < n; ++i) found = std::max<long>(found, number(ids + i));
      drop(n, ids);
    }
    return found;
  }
  // A window names its process too, but from inside a sandbox such as Flatpak's that is
  // a number of its own. The server's counts, if it numbers processes as we do: it may
  // run outside our container.
  long process(Window w) {
    static bool same = asked(XAllocID(d)) == getpid();
    if (long found = same ? asked(w) : 0; found > 0) return found;
    // Of a program on another computer or in another container it means nothing here.
    XTextProperty at{};
    char own[256] = "";
    gethostname(own, sizeof own - 1);
    bool here = XGetWMClientMachine(d, w, &at) && at.value && !strcmp(reinterpret_cast<char *>(at.value), own);
    if (at.value) XFree(at.value);
    auto pid = windows.list(w, windows.atom("_NET_WM_PID"), XA_CARDINAL);
    return here && !pid.empty() ? long(pid[0]) : 0;
  }
  // A script counts as itself, not as what runs it, so it can be started again.
  std::string program(Window w) {
    auto pid = process(w);
    if (!pid) return {};
    auto dir = "/proc/" + std::to_string(pid);
    std::error_code e;
    auto path = std::filesystem::read_symlink(dir + "/exe", e).string();
    if (path.ends_with(" (deleted)")) path.resize(path.size() - 10); // updated since
    std::ifstream line(dir + "/cmdline");
    std::string first, script;
    std::getline(line, first, '\0'), std::getline(line, script, '\0');
    char start[2]{};
    if (script.starts_with('/') && !access(script.c_str(), X_OK) && std::ifstream(script).read(start, 2) && start[0] == '#' && start[1] == '!') return script;
    return path;
  }
  // As the menu calls it: "Files", not "org.gnome.Nautilus".
  std::string name(Window w, const std::string &path) {
    XClassHint hint{};
    std::string kind;
    if (XGetClassHint(d, w, &hint)) {
      if (hint.res_class) kind = hint.res_class;
      XFree(hint.res_name), XFree(hint.res_class);
    }
    if (kind.empty()) kind = std::filesystem::path(path).filename();
    auto [known, fresh] = names.try_emplace(lower(kind));
    if (fresh) {
      menu();
      if (known->second.empty()) known->second = kind;
    }
    return known->second;
  }
  static std::string lower(std::string s) {
    for (auto &c : s) c = char(tolower((unsigned char)c));
    return s;
  }
  void menu() {
    auto env = [](const char *name, std::string otherwise) { auto v = getenv(name); return v && *v ? std::string(v) : otherwise; };
    auto home = env("HOME", "/") + "/.local/share";
    std::stringstream dirs(env("XDG_DATA_HOME", home) + ":" + home + "/flatpak/exports/share:/var/lib/flatpak/exports/share:" + env("XDG_DATA_DIRS", "/usr/local/share:/usr/share"));
    for (std::string dir; std::getline(dirs, dir, ':');) {
      std::error_code e;
      for (auto &file : std::filesystem::directory_iterator(dir + "/applications", e)) {
        if (file.path().extension() != ".desktop") continue;
        std::ifstream in(file.path());
        std::string name, kind = file.path().stem();
        bool own = false; // its own part, not one of its actions
        for (std::string line; std::getline(in, line);) {
          if (line.starts_with('[')) own = line == "[Desktop Entry]";
          else if (own && line.starts_with("Name=")) name = line.substr(5);
          else if (own && line.starts_with("StartupWMClass=")) kind = line.substr(15);
        }
        // Only for windows that are there. The first directory counts most.
        if (auto known = names.find(lower(kind)); known != names.end() && known->second.empty()) known->second = name;
      }
    }
  }

  // The front one first, those that are minimized last.
  std::vector<std::pair<Window, std::string>> open() {
    std::vector<std::pair<Window, std::string>> all, small;
    auto list = windows.list(root, windows.atom("_NET_CLIENT_LIST_STACKING"), XA_WINDOW);
    if (list.empty()) list = windows.list(root, windows.atom("_NET_CLIENT_LIST"), XA_WINDOW);
    std::error_code e;
    auto own = std::filesystem::read_symlink("/proc/self/exe", e).parent_path();
    for (auto i = list.rbegin(); i != list.rend(); ++i) {
      auto type = windows.list(*i, windows.atom("_NET_WM_WINDOW_TYPE"), XA_ATOM);
      Window owner;
      // A dialog belongs to another window, which is the one to fill.
      if ((!type.empty() && type[0] != windows.atom("_NET_WM_WINDOW_TYPE_NORMAL")) ||
          (XGetTransientForHint(d, *i, &owner) && owner) || has(*i, windows.atom("_NET_WM_STATE_SKIP_TASKBAR")))
        continue;
      auto path = program(*i);
      std::filesystem::path file(path);
      if (path.empty() || (file.parent_path() == own && file.filename().string().starts_with("laminar"))) continue; // our viewer
      (state(*i) & Small ? small : all).emplace_back(*i, path);
    }
    all.insert(all.end(), small.begin(), small.end());
    return all;
  }
  size_t list(char *out, size_t size) {
    std::lock_guard lock(mutex);
    auto start = std::chrono::steady_clock::now();
    std::string text;
    for (auto &[w, path] : open()) {
      if (path.find_first_of("\t\n") != path.npos) continue;
      auto line = path + "\t" + name(w, path) + "\n";
      if (text.size() + line.size() <= size && text.find("\n" + path + "\t") == text.npos && !text.starts_with(path + "\t")) text += line;
    }
    note("Programs listed in %lld us\n", (long long)std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - start).count());
    memcpy(out, text.data(), text.size());
    return text.size();
  }

  void maximize(Window w, bool on, unsigned which) {
    if (which) windows.ask(w, "_NET_WM_STATE", on, which & Wide ? wide : high, which == (Wide | High) ? high : 0, 2);
    XSync(d, False);
  }
  // Until the window manager has done it, or for a second.
  template <class F> bool settled(F done) {
    for (int i = 0; i < 50; ++i, usleep(20'000))
      if (done()) return true;
    return false;
  }
  // Those we filled, unless someone changed them since. Whether there were any.
  bool back() {
    std::lock_guard lock(mutex);
    return back(0);
  }
  bool back(Window but) {
    bool any = false;
    for (auto w : windows.list(root, windows.atom("_NET_CLIENT_LIST"), XA_WINDOW)) {
      auto was = windows.list(w, mark, XA_CARDINAL);
      if (was.empty() || w == but) continue;
      XDeleteProperty(d, w, mark);
      auto now = state(w);
      if ((now & (Wide | High)) != (Wide | High) || now & Small) continue;
      auto ours = unsigned((Wide | High) & ~was[0]);
      maximize(w, false, ours);
      settled([&] { return !(state(w) & ours); });
      if (was[0] & Small) XIconifyWindow(d, w, DefaultScreen(d));
      any = true;
    }
    XSync(d, False);
    return any;
  }
  bool show(const std::string &path, unsigned wait) {
    auto find = [&]() -> Window {
      std::lock_guard lock(mutex);
      for (auto &[w, file] : open())
        if (file == path) return w;
      return 0;
    };
    auto until = std::chrono::steady_clock::now() + std::chrono::milliseconds(wait);
    auto w = find();
    while (!w && std::chrono::steady_clock::now() < until) {
      usleep(100'000);
      // One that has just opened gets a moment to find its own place, and a splash
      // screen to go.
      if (find()) usleep(500'000), w = find();
    }
    if (!w) return false;
    std::lock_guard lock(mutex);
    // Chosen again after a lost link, and still as we left it: how it was then counts.
    auto now = state(w);
    bool ours = !windows.list(w, mark, XA_CARDINAL).empty() && (now & (Wide | High)) == (Wide | High);
    back(ours ? w : 0);
    // A game in full screen isn't touched.
    if (!ours && !has(w, whole)) {
      unsigned long was = now;
      XChangeProperty(d, w, mark, XA_CARDINAL, 32, PropModeReplace, reinterpret_cast<unsigned char *>(&was), 1);
      maximize(w, true, Wide | High);
    }
    windows.ask(w, "_NET_ACTIVE_WINDOW", 2, CurrentTime, 0);
    XSync(d, False);
    if (!settled([&] { return has(w, whole) || ((state(w) & (Wide | High | Small)) == (Wide | High)); })) fprintf(stderr, "The window keeps its own size\n");
    return true;
  }
};
