// The programs a viewer may pick under "Start in". The core remembers them and
// opens one on its own thread if the desktop has no window for it any more.
#pragma once
#include "note.h"
#include <filesystem>
#include <fstream>
#include <map>
#include <mutex>
#include <sstream>
#include <string>

struct Programs {
  std::map<std::string, std::string> names;
  template<class T> static void share(T *one) {
    static T *app = one;
    live_apps({.list = [](char *out, size_t size) {
                 auto start = live_clock();
                 auto n = app->list(out, size);
                 note("Programs listed in %lld us\n", (long long)(live_clock() - start) / 1000);
                 return n;
               },
               .show = [](const char *path, uint32_t wait) { return app->show(path, wait); },
               .again = [](const char *, uint32_t) { return true; }, // a maximized window follows the screen by itself
               .back = [] { app->back(); }});
  }
  static bool offer(const std::string &path) {
    std::error_code e;
    static const auto own = std::filesystem::read_symlink("/proc/self/exe", e).parent_path();
    std::filesystem::path file(path);
    return !path.empty() && !(file.parent_path() == own && file.filename().string().starts_with("laminar"));
  }
  static void add(std::string &text, size_t size, const std::string &path, const std::string &name) {
    if (path.find_first_of("\t\n") != path.npos || name.find_first_of("\t\n") != name.npos) return;
    auto line = path + "\t" + name + "\n";
    if (text.size() + line.size() <= size && text.find("\n" + path + "\t") == text.npos && !text.starts_with(path + "\t")) text += line;
  }
  static size_t copy(char *out, const std::string &text) {
    memcpy(out, text.data(), text.size());
    return text.size();
  }
  // A script counts as itself, not as what runs it, so it can be started again.
  static std::string program(long pid) {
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
  std::string name(std::string kind, const std::string &path) {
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
  using Menu = std::map<std::string, std::string>;
  void menu(Menu *list = nullptr) {
    auto env = [](const char *name, std::string otherwise) { auto v = getenv(name); return v && *v ? std::string(v) : otherwise; };
    auto home = env("HOME", "/") + "/.local/share";
    std::stringstream dirs(env("XDG_DATA_HOME", home) + ":" + home + "/flatpak/exports/share:/var/lib/flatpak/exports/share:" + env("XDG_DATA_DIRS", "/usr/local/share:/usr/share"));
    for (std::string dir; std::getline(dirs, dir, ':');) {
      std::error_code e;
      for (auto &file : std::filesystem::directory_iterator(dir + "/applications", e)) {
        if (file.path().extension() != ".desktop") continue;
        std::ifstream in(file.path());
        std::string name, kind = file.path().stem(), id = kind, only, except;
        bool application = false, hidden = false, launch = false;
        bool own = false; // its own part, not one of its actions
        for (std::string line; std::getline(in, line);) {
          if (line.starts_with('[')) own = line == "[Desktop Entry]";
          else if (!own) continue;
          else if (line == "Type=Application") application = true;
          else if (line == "Hidden=true" || line == "NoDisplay=true") hidden = true;
          else if (line.starts_with("Exec=") || line == "DBusActivatable=true") launch = true;
          else if (line.starts_with("OnlyShowIn=")) only = line.substr(11);
          else if (line.starts_with("NotShowIn=")) except = line.substr(10);
          else if (line.starts_with("Name=")) name = line.substr(5);
          else if (line.starts_with("StartupWMClass=")) kind = line.substr(15);
        }
        // GNOME gives us its menu but no list of windows.
        if (list && application && launch && !hidden && !name.empty() && !id.starts_with('-') &&
            (only.empty() || only.find("GNOME;") != only.npos) && except.find("GNOME;") == except.npos)
          list->try_emplace(id, name);
        // The first directory counts most.
        if (auto known = names.find(lower(kind)); known != names.end() && known->second.empty()) known->second = name;
      }
    }
  }
};
