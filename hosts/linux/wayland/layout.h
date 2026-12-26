// Leave the viewer's display alone only once we can see it at the right size.
// Nothing here runs on a picture or input thread.
#pragma once
#include "../afterwards.h"
#include "rules.h"

struct Layout {
  Afterwards restore, remove;
  std::string display, focus;
  std::vector<std::string> before;
  static bool hypr() {
    return getenv("HYPRLAND_INSTANCE_SIGNATURE") && !access("/usr/bin/hyprctl", X_OK) &&
           !system("/usr/bin/hyprctl eval 'assert(type(hl.dsp.focus)==\"function\")' >/dev/null");
  }
  static bool kde() { return strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "KDE") && !access("/usr/bin/kscreen-doctor", X_OK); }
  static bool gnome() { return strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "GNOME") && !access("/usr/bin/gjs", X_OK); }
  static bool connector(const std::string &id) {
    return !id.empty() && id.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-") == id.npos;
  }
  // Disabling a Hyprland output moves its workspace to the other one.
  // After the temporary output goes away, focus the original workspace.
  static int workspace() {
    auto info = Monitors::run("/usr/bin/hyprctl monitors");
    auto pos = info.find("active workspace: ");
    int id = 0;
    if (pos != info.npos) sscanf(info.c_str() + pos, "active workspace: %d", &id);
    return id;
  }
  bool remember(const Desk &desk) {
    for (auto &o : desk.outputs) {
      if (!connector(o->id)) return false;
      before.push_back(o->id);
    }
    return !before.empty();
  }

  bool set(Rules::Mode mode) {
    pollfd reply{restore.to, POLLIN, 0};
    char ok;
    return write(restore.to, &mode, sizeof mode) == sizeof mode && poll(&reply, 1, 1500) > 0 && read(restore.to, &ok, 1) == 1;
  }
  // Mutter accepts only the mode IDs it gave us. Keep the complete logical
  // layout, including groups of mirrors. Method 1 changes it until logout.
  static constexpr const char *mutter = R"js(exec /usr/bin/gjs -c '
const {Gio, GLib} = imports.gi;
const name = "org.gnome.Mutter.DisplayConfig";
const call = (what, args, iface = name) => Gio.DBus.session.call_sync(name, "/org/gnome/Mutter/DisplayConfig", iface,
    what, args, null, 0, 3000, null).deepUnpack();
const state = () => call("GetCurrentState", null);
const [serial, monitors, groups] = state();
const modes = new Map(monitors.map(([key, modes]) => [key[0], modes.find(m => m[6]["is-current"]?.unpack())]));
const layout = groups.map(([x,y,scale,t,primary,outputs]) =>
    [x,y,scale,t,primary,outputs.map(([id]) => [id,modes.get(id)[0],{}])]);
const extra = layout.find(g => g[5].length === 1 && g[5][0][0] === ARGV[0]);
const own = layout.filter(g => g !== extra);
if (!extra || !own.length || !monitors.some(([key]) => key[0] === ARGV[0] && key[2] === "Virtual remote monitor")) throw Error("No separate display");
const apply = (s, list) => call("ApplyMonitorsConfig", new GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", [s,1,list,{}]));
const scale = modes.get(ARGV[0])[5].includes(+ARGV[1]) ? +ARGV[1] : 1;
const only = ARGV[2] === "1";
const next = only ? [] : own.map(g => [...g.slice(0,4),false,g[5]]);
next.push([only ? 0 : extra[0],only ? 0 : extra[1],scale,0,true,extra[5]]);
apply(serial,next);
// With only a virtual screen Mutter has no next frame on the monitor
// to turn it off. Power down, then resume with just the virtual screen.
const power = mode => call("Set", new GLib.Variant("(ssv)", [name,"PowerSaveMode",new GLib.Variant("i",mode)]), "org.freedesktop.DBus.Properties");
if (only) try { power(3); } finally { power(0); }
if (!GLib.file_get_contents("/dev/stdin")[1].length) imports.system.exit(0);
const [now, , active] = state();
if (active.some(g => g[5].some(o => o[0] === ARGV[0]))) apply(now,layout);
else printerr("The portal removed the screen before restoration");
' )js";

  bool arrange(Portal *extra, const Settings &s, Hand &hand) {
    auto placed = [&](const Desk::Output &o) {
      hand.width = o.width, hand.height = o.height;
      hand.output(o);
      return true;
    };
    bool direct = !extra;
    bool only = s.phone_session == 2;
    if (direct) {
      Desk desk;
      auto o = desk.find(display);
      if (!o || o->w != s.width || o->h != s.height) return false;
      if (!only || desk.outputs.size() == 1) return hand.output(*o), true;
      if (before.size() != 1 || desk.outputs.size() != 2 || !desk.find(before.front()) || !set({})) return false;
    } else {
      for (int i = 0; i < 50 && display.empty(); ++i) {
        Desk desk;
        for (auto &o : desk.outputs)
          if (std::find(before.begin(), before.end(), o->id) == before.end() && o->w == s.width && o->h == s.height && connector(o->id))
            display = o->id;
        if (display.empty()) usleep(20000);
      }
      if (display.empty()) return false;
      if (only) {
        Desk desk;
        if (before.size() != 1 || desk.outputs.size() != 2 || !desk.find(before.front()) || !desk.find(display)) return false;
      }
    }
    auto scale = s.scale >= 2 ? "2" : "1";
    if (!direct && kde()) {
      // Disabling a monitor ends KWin's original input grant. It can
      // also change output priority after a crash. Keep the monitors on.
      if (only) return false;
      // KWin can remember the scale of a previous virtual screen.
      auto desk = Desk();
      auto output = desk.find(display);
      if (output && output->height && output->width == int(s.width / (s.scale >= 2 ? 2 : 1))) return placed(*output);
      if (system(("/usr/bin/kscreen-doctor output." + display + ".scale." + scale + " >/dev/null").c_str())) return false;
    } else if (!direct && gnome()) {
      // Keep the grant's bus connection until Mutter has put the monitors
      // back. Otherwise a crash races the portal removing the last output.
      int fd = sd_bus_get_fd(extra->bus);
      if (fd < 0 || !restore.promise(":", mutter + display + " " + scale + (only ? " 1; " : " 0; "), fd)) return false;
    } else if (!direct) return !only;
    for (int i = 0; i < 60; ++i) {
      usleep(20000);
      Desk desk;
      auto o = desk.find(display);
      if (!o || !o->width || !o->height || (only && desk.outputs.size() != 1)) continue;
      if (direct && !focus.empty() && system(focus.c_str())) return false;
      if (!only && i < 10 && o->width == int(s.width)) continue;
      return placed(*o); // Exclusive may have moved it
    }
    return false;
  }
};
