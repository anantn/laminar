// The portal only talks to the connection that obtained permission. Let a further
// window ask that connection for its PipeWire fd and send its input through it.
// The address is private to this host and the processes it starts.
#pragma once
#include "portal.h"
#include <systemd/sd-id128.h>

struct Beside {
  static constexpr const char *address = "LAMINAR_WAYLAND_BESIDE";
  static int forward(sd_bus_message *request, void *data, sd_bus_error *) {
    auto &portal = *static_cast<Portal *>(data);
    if (!sd_bus_message_get_path(request) || portal.link != sd_bus_message_get_path(request)) return 0;
    const char *method = sd_bus_message_get_member(request), *id;
    if (!method || sd_bus_message_read(request, "s", &id) <= 0) return -EINVAL;
    auto &all = portal.screens;
    auto s = std::find_if(all.begin(), all.end(), [&](auto &s) { return s.id == id; });
    if (s == all.end()) return -ENOENT;
    bool pictures = sd_bus_message_is_method_call(request, Portal::cast, "OpenPipeWireRemote");
    if (pictures) portal.shared = true;
    if (!pictures && (!sd_bus_message_is_method_call(request, Portal::remote, method) ||
                      !std::string_view(method).starts_with("Notify"))) return -EINVAL;
    sd_bus_message *m = nullptr;
    int r = sd_bus_message_new_method_call(portal.bus, &m, Portal::name, Portal::path, pictures ? Portal::cast : Portal::remote, method);
    if (r >= 0) r = sd_bus_message_append(m, "o", portal.session.c_str());
    if (r >= 0) r = sd_bus_message_copy(m, request, true);
    auto answer = [](sd_bus_message *m, void *p, sd_bus_error *) {
      auto request = static_cast<sd_bus_message *>(p);
      int fd;
      if (auto e = sd_bus_message_get_error(m)) return sd_bus_reply_method_error(request, e);
      if (sd_bus_message_read(m, "h", &fd) > 0) return sd_bus_reply_method_return(request, "h", fd);
      return sd_bus_reply_method_return(request, "");
    };
    sd_bus_slot *slot = nullptr;
    if (r >= 0) r = sd_bus_call_async(portal.bus, &slot, m, answer, request, 1'000'000);
    sd_bus_message_unref(m);
    if (r < 0) return r;
    sd_bus_message_ref(request);
    sd_bus_slot_set_destroy_callback(slot, [](void *p) { sd_bus_message_unref(static_cast<sd_bus_message *>(p)); });
    sd_bus_slot_set_floating(slot, 1);
    return 1;
  }
  static bool offer(Portal &p) {
    sd_id128_t key;
    char text[SD_ID128_STRING_MAX];
    const char *name;
    if (sd_id128_randomize(&key) < 0 || sd_bus_get_unique_name(p.bus, &name) < 0) return false;
    p.link = std::string("/laminar/") + sd_id128_to_string(key, text);
    if (sd_bus_add_filter(p.bus, nullptr, forward, &p) < 0) return false;
    std::ostringstream out;
    out << name << ' ' << p.link;
    for (auto &s : p.screens) out << ' ' << s.id << ' ' << s.node << ' ' << s.width << ' ' << s.height;
    return !setenv(address, out.str().c_str(), 1);
  }
  static bool take(Portal &p, const std::string &id) {
    std::istringstream in(getenv(address) ?: "");
    unsetenv(address);
    Portal::Stream s;
    if (!(in >> p.parent >> p.link) || sd_bus_open_user(&p.bus) < 0) return false;
    while (in >> s.id >> s.node >> s.width >> s.height)
      if (s.id == id) return p.screens.push_back(s), true;
    return false;
  }
};
