// One icon for the desktop that owns This computer.
#pragma once
#include "notice.h"

struct TrayTip {
  std::string text = "Sharing";

  bool change(std::string_view viewer, bool controlling) {
    // Panels accept markup in the second line. Device names are plain text.
    std::string next;
    for (char c : viewer) {
      if (c == '&') next += "&amp;";
      else if (c == '<') next += "&lt;";
      else if (c == '>') next += "&gt;";
      else next += c;
    }
    next += viewer.empty() ? "Sharing" : controlling ? " is in control" : " is watching";
    if (text == next) return false;
    text = std::move(next);
    return true;
  }
};

#ifdef LAMINAR_NOTIFICATIONS
#include <sys/eventfd.h>

struct Tray {
  static constexpr auto item = "org.kde.StatusNotifierItem", path = "/StatusNotifierItem",
                        watcher = "org.kde.StatusNotifierWatcher", menu = "/Menu", open = "Open Laminar";
  const int wake = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
  std::mutex turn;
  TrayTip tip;
  sd_bus *bus = nullptr;
  std::string owner, token;

  static int get(sd_bus *, const char *, const char *, const char *property, sd_bus_message *reply, void *p, sd_bus_error *) {
    std::string_view key = property;
    if (key == "ItemIsMenu") return sd_bus_message_append(reply, "b", 0);
    if (key == "Menu") return sd_bus_message_append(reply, "o", menu);
    if (key == "Version") return sd_bus_message_append(reply, "u", 2); // From 3 on, clients send events in groups.
    if (key == "ToolTip") {
      auto &tray = *static_cast<Tray *>(p);
      std::unique_lock lock(tray.turn);
      auto text = tray.tip.text;
      lock.unlock();
      return sd_bus_message_append(reply, "(sa(iiay)ss)", PairDesktop::icon, 0, "Laminar", text.c_str());
    }
    const char *value = key == "Category" ? "ApplicationStatus" : key == "Status" ? "Active" :
                        key == "Title" ? "Laminar" : PairDesktop::icon;
    return sd_bus_message_append(reply, "s", value);
  }

  static int click(sd_bus_message *m, void *p, sd_bus_error *) {
    auto &tray = *static_cast<Tray *>(p);
    if (sd_bus_message_is_method_call(m, item, "ProvideXdgActivationToken")) {
      const char *value;
      if (sd_bus_message_read(m, "s", &value) > 0) tray.token = value;
    } else PairDesktop::openViewer(std::exchange(tray.token, {}));
    return sd_bus_reply_method_return(m, "");
  }

  // Ubuntu shows no icon without a menu, and opens that on a click. It has one entry, with the number 1.
  static int choose(sd_bus_message *m, void *p, sd_bus_error *) {
    if (sd_bus_message_is_method_call(m, nullptr, "GetLayout"))
      return sd_bus_reply_method_return(m, "u(ia{sv}av)", 1, 0, 1, "children-display", "s", "submenu",
                                        1, "(ia{sv}av)", 1, 1, "label", "s", open, 0);
    if (sd_bus_message_is_method_call(m, nullptr, "GetGroupProperties"))
      return sd_bus_reply_method_return(m, "a(ia{sv})", 2, 0, 1, "children-display", "s", "submenu", 1, 1, "label", "s", open);
    if (sd_bus_message_is_method_call(m, nullptr, "AboutToShow")) return sd_bus_reply_method_return(m, "b", 0);
    int entry;
    const char *what;
    if (sd_bus_message_read(m, "is", &entry, &what) > 0 && entry == 1 && std::string_view(what) == "clicked")
      PairDesktop::openViewer(std::exchange(static_cast<Tray *>(p)->token, {}));
    return sd_bus_reply_method_return(m, "");
  }

  // Subscribe before asking who owns the panel, so even a late start is seen.
  static int panel(sd_bus_message *m, void *p, sd_bus_error *) {
    auto &tray = *static_cast<Tray *>(p);
    if (sd_bus_message_is_method_error(m, nullptr)) return 0;
    if (sd_bus_message_is_signal(m, "org.freedesktop.DBus", "NameOwnerChanged")) sd_bus_message_skip(m, "ss");
    const char *name;
    if (sd_bus_message_read(m, "s", &name) <= 0 || tray.owner == name) return 0;
    tray.owner = name;
    tray.token.clear();
    if (*name) sd_bus_call_method_async(tray.bus, nullptr, name, "/StatusNotifierWatcher", watcher,
                                        "RegisterStatusNotifierItem", nullptr, nullptr, "s", path);
    return 0;
  }

  void run() {
    static const sd_bus_vtable table[] = {
      SD_BUS_VTABLE_START(0),
      SD_BUS_PROPERTY("Category", "s", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("Id", "s", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("Title", "s", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("Status", "s", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("IconName", "s", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("ItemIsMenu", "b", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("Menu", "o", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_PROPERTY("ToolTip", "(sa(iiay)ss)", get, 0, 0),
      SD_BUS_SIGNAL("NewToolTip", "", 0),
      SD_BUS_METHOD("ProvideXdgActivationToken", "s", "", click, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_METHOD("Activate", "ii", "", click, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_METHOD("SecondaryActivate", "ii", "", click, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_VTABLE_END
    };
    static const sd_bus_vtable entries[] = {
      SD_BUS_VTABLE_START(0),
      SD_BUS_PROPERTY("Version", "u", get, 0, SD_BUS_VTABLE_PROPERTY_CONST),
      SD_BUS_METHOD("GetLayout", "iias", "u(ia{sv}av)", choose, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_METHOD("GetGroupProperties", "aias", "a(ia{sv})", choose, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_METHOD("AboutToShow", "i", "b", choose, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_METHOD("Event", "isvu", "", choose, SD_BUS_VTABLE_UNPRIVILEGED),
      SD_BUS_VTABLE_END
    };
    if (sd_bus_open_user(&bus) < 0) return;
    auto changed = [](sd_event_source *, int fd, uint32_t, void *p) {
      auto &tray = *static_cast<Tray *>(p);
      eventfd_t count;
      if (!eventfd_read(fd, &count) && !tray.owner.empty())
        sd_bus_emit_signal(tray.bus, path, item, "NewToolTip", "");
      return 0;
    };
    if (sd_bus_add_object_vtable(bus, nullptr, path, item, table, this) >= 0 &&
        sd_bus_add_object_vtable(bus, nullptr, menu, "com.canonical.dbusmenu", entries, this) >= 0 &&
        sd_bus_attach_event(bus, nullptr, 0) >= 0 &&
        sd_event_add_io(sd_bus_get_event(bus), nullptr, wake, EPOLLIN, changed, this) >= 0) {
      sd_bus_add_match(bus, nullptr, "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',"
                       "member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'", panel, this);
      sd_bus_call_method_async(bus, nullptr, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                               "GetNameOwner", panel, this, "s", watcher);
      while (sd_bus_is_open(bus) > 0 && sd_event_run(sd_bus_get_event(bus), UINT64_MAX) >= 0) {}
    }
    sd_bus_unref(bus);
  }

  static void show(std::string_view viewer, bool controlling) {
    // Only the primary host publishes. Even shutdown never waits for the bus.
    static auto *tray = [] {
      auto *t = new Tray;
      if (t->wake >= 0) std::thread([t] { t->run(); }).detach();
      return t;
    }();
    if (tray->wake < 0) return;
    std::lock_guard lock(tray->turn);
    if (tray->tip.change(viewer, controlling)) eventfd_write(tray->wake, 1);
  }
};
#else
struct Tray {
  static void show(std::string_view, bool) {}
};
#endif
