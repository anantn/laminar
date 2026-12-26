// The core calls these on its launch and menu threads. Window titles and
// program names never go into a command: only the desktop's window numbers do.
#pragma once
#include "../programs.h"
#include "desktop.h"

struct StartIn : Programs, Desktop {
  bool hypr = getenv("HYPRLAND_INSTANCE_SIGNATURE");
  bool gnome = !hypr && strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "GNOME");
  struct Item {
    std::string id, kind;
    long pid;
    int rank, state;
    uint64_t displaced = 0;
    int from = -1; // workspace on Hyprland, output on KDE
  };
  // A zero state means a window we can fill. Keep full screen and partly
  // maximized windows as they are.
  std::string display;
  Item filled{};
  std::mutex mutex;
  bool ending = false;

  void screen(const std::string &name) {
    std::lock_guard lock(mutex);
    display = name;
    ending = false;
  }

  std::string ask(const std::string &id, bool back) {
    // Only the host's own checked connector name goes into the script.
    auto output = id.empty() ? "" : display;
    auto from = std::to_string(back ? filled.from : -1);
    auto was = std::to_string(back ? filled.state : 0);
    if (hypr) return hyprland("local target,screen,undo,from,was,restore='" + id + "','" + output + "'," +
                               (back ? "true," : "false,") + from + "," + was + "," + std::to_string(back ? filled.displaced : 0) + R"(
local rows={}
local function fill(w)
  hl.dispatch(hl.dsp.window.fullscreen({window='address:'..w.address,mode='maximized'}))
end
for _,w in ipairs(hl.get_windows()) do
  if w.mapped and not w.hidden then
    local key=w.address..'-'..w.stable_id
    local state,changed,home=w.fullscreen or 0,0,-1
    if key==target then
      local function move(id)
        hl.dispatch(hl.dsp.window.move({window='address:'..w.address,workspace=tostring(id),silent=true}))
      end
      if not undo then
        local m=screen~='' and hl.get_monitor(screen)
        if m and w.monitor.name~=screen and w.workspace.id>0 then
          home=w.workspace.id
          move(m.active_workspace.id)
        end
        -- Focusing another window can take the first out of maximized mode.
        local old=hl.get_active_window()
        local big=old and old.fullscreen==1
        hl.dispatch(hl.dsp.focus({window='address:'..w.address}))
        if big and old.fullscreen==0 then changed=old.stable_id end
        if state<=1 and w.fullscreen==0 and w.active then fill(w) end
      else
        local other
        for _,v in ipairs(hl.get_windows()) do
          if v.mapped and not v.hidden and
             ((w.active and tonumber(v.stable_id)==restore and v.workspace.id==w.workspace.id) or
              (from>0 and v.workspace.id==from and v.fullscreen==1)) then other=v end
        end
        if state==1 and was==0 then fill(w) end
        if from>0 then
          move(from)
          if was==1 and w.fullscreen==0 then fill(w) end
        end
        if other and other.fullscreen==0 then fill(other) end
      end
    end
    table.insert(rows,key..' '..w.pid..' '..w.focus_history_id..' '..state..' '..changed..' '..home..' '..w.class:gsub('%c',''))
  end
end
return table.concat(rows,'\n'))");
    if (!strstr(getenv("XDG_CURRENT_DESKTOP") ?: "", "KDE")) return {};
    return kwin("const was=" + was + ", from=" + from + ", screen='" + output + "', target='" + id + "', undo=" + (back ? "true" : "false") + R"(;
const rows=[];
for (const w of workspace.windowList()) {
  if (!w.normalWindow || w.skipTaskbar || w.transient) continue;
  const key=String(w.internalId);
  const state=w.fullScreen || !w.maximizable ? 4 : w.maximizeMode;
  const small=w.minimized;
  let home=-1;
  if (key===target) {
    const outputs=workspace.screens;
    const to=outputs.findIndex(o=>o.name===screen);
    if (!undo) {
      if (to>=0 && w.output.name!==screen) {
        home=outputs.indexOf(w.output);
        workspace.sendClientToScreen(w,outputs[to]);
      }
      workspace.activeWindow=w;
    }
    if (undo && !small && state===((was&7) || 3)) {
      if (!(was&7)) w.setMaximize(false,false);
      if (from>=0 && outputs[from]) workspace.sendClientToScreen(w,outputs[from]);
      if (was&8) w.minimized=true;
    } else if (!undo && state===0) w.setMaximize(true,true);
  }
  rows.push([key,w.pid,w.active ? -1000000 : (small ? 1000000 : 0)-w.stackingOrder,state+(small ? 8 : 0),home,String(w.resourceClass).replace(/[\r\n\t]/g,'')].join(' '));
}
report(rows.join('\n')+'\n');)");
  }

  std::vector<Item> windows(const std::string &id = {}, bool back = false) {
    std::istringstream rows(ask(id, back));
    std::vector<Item> all;
    for (std::string line; std::getline(rows, line);) {
      std::istringstream row(line);
      Item w;
      if (!(row >> w.id >> w.pid >> w.rank >> w.state) || w.pid <= 0 || w.id.find_first_not_of("0123456789abcdefABCDEFx-{}") != w.id.npos) continue;
      if (hypr && !(row >> w.displaced)) continue;
      if (!(row >> w.from)) continue;
      std::getline(row >> std::ws, w.kind);
      all.push_back(w);
    }
    std::sort(all.begin(), all.end(), [](auto &a, auto &b) { return a.rank < b.rank; });
    return all;
  }
  // app-gnome-ID-PID.scope, or app-ID, @ and more for a service. Dashes in the
  // desktop id itself are escaped, as are spaces and other special bytes.
  static std::string desktopId(std::string unit) {
    if (!unit.starts_with("app-")) return {};
    if (unit.ends_with(".scope") && unit.rfind('-') > 4) unit.erase(unit.rfind('-'));
    else if (unit.ends_with(".service")) unit.erase(std::min(unit.find('@'), unit.size() - 8));
    else return {};
    unit.erase(0, unit.rfind('-') + 1);
    for (size_t i = 0; (i = unit.find("\\x", i)) != unit.npos; ++i) {
      unsigned byte;
      if (sscanf(unit.c_str() + i, "\\x%2x", &byte) == 1) unit.replace(i, 4, 1, char(byte));
    }
    return unit;
  }
  void gnomeMenu(std::string &text, size_t size) {
    std::map<std::string, size_t> rank;
    auto uid = std::to_string(getuid());
    auto apps = "/sys/fs/cgroup/user.slice/user-" + uid + ".slice/user@" + uid + ".service/app.slice";
    std::error_code e;
    for (std::filesystem::recursive_directory_iterator it(apps, e), end; it != end; it.increment(e)) {
      auto unit = it->path().filename().string();
      if (unit.ends_with(".slice")) continue;
      it.disable_recursion_pending();
      if (auto id = desktopId(unit); !id.empty()) rank[id] = 0;
    }
    // Files and other programs started over D-Bus can have just a bus name.
    sd_bus *bus = nullptr;
    char **owned = nullptr;
    if (sd_bus_open_user(&bus) >= 0) {
      sd_bus_set_method_call_timeout(bus, 1'000'000);
      if (sd_bus_list_names(bus, &owned, nullptr) >= 0) {
        for (auto p = owned; *p; ++p) {
          if (**p != ':') rank[*p] = 0;
          free(*p);
        }
        free(owned);
      }
      sd_bus_flush_close_unref(bus);
    }
    if (auto f = popen("gsettings get org.gnome.shell favorite-apps", "re")) {
      char *part = nullptr;
      size_t capacity = 0, place = 0;
      while (getdelim(&part, &capacity, '\'', f) > 0) {
        std::string id(part);
        if (id.ends_with(".desktop'")) rank.try_emplace(id.substr(0, id.size() - 9), ++place);
      }
      free(part);
      pclose(f);
    }
    Menu entries;
    menu(&entries);
    std::vector<std::tuple<size_t, std::string, std::string>> order;
    for (auto &[id, name] : entries)
      order.emplace_back(rank.contains(id) ? rank[id] : SIZE_MAX, lower(name), id);
    std::sort(order.begin(), order.end());
    for (auto &[priority, name, id] : order) add(text, size, "desktop:" + id, entries.at(id));
  }
  size_t list(char *out, size_t size) {
    std::string text;
    if (gnome) gnomeMenu(text, size);
    else for (auto &w : windows()) {
      auto path = program(w.pid);
      if (offer(path)) add(text, size, path, name(w.kind, path));
    }
    return copy(out, text);
  }
  bool show(const std::string &path, unsigned wait) {
    auto until = live_clock() + wait * 1'000'000ULL;
    do {
      for (auto &w : windows()) {
        if (program(w.pid) != path) continue;
        std::lock_guard lock(mutex);
        if (ending) return false;
        if (filled.id == w.id) return true;
        restore();
        for (auto &now : windows(w.id)) if (now.id == w.id) {
          if (!now.state || (now.state & 8) || now.from >= 0) filled = now;
          return true;
        }
      }
      if (!wait) break;
      usleep(100'000);
    } while (live_clock() < until);
    return false;
  }
  void restore() {
    if (!filled.id.empty()) windows(filled.id, true), filled = {};
  }
  // With --once the process can end before the launch thread gets to it.
  void back(bool end = false) {
    std::lock_guard lock(mutex);
    ending |= end;
    restore();
  }
};
