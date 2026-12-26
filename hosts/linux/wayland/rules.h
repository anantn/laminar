// Hyprland reads a connected output manager's settings over the rules it
// loads from disk. Keep the connection in the process that undoes the change.
#pragma once
#include "wlr-output-management-unstable-v1.h"
#include "desk.h"
#include "desktop.h"
#include <map>
#include <systemd/sd-login.h>

struct Rules {
  struct Mode { unsigned w, h; int scale, hz; };
  using Head = zwlr_output_head_v1;
  using Manager = zwlr_output_manager_v1;
  using Change = zwlr_output_configuration_v1;
  struct Monitor { std::string name; bool enabled = false; };
  std::map<Head *, Monitor> heads;
  Manager *manager = nullptr;
  uint32_t serial = 0;
  Desk desk;

  // On a text console Hyprland can list the monitor as enabled even
  // though every modeset failed. Keep our rules until it has DRM back.
  static bool inactive() {
    char *session = nullptr;
    if (sd_uid_get_display(getuid(), &session) < 0) return false;
    int active = sd_session_is_active(session);
    free(session);
    return active == 0;
  }

  static void head(void *p, Manager *, Head *h) {
    static constexpr auto skip = [](void *, Head *, auto...) {};
    static const zwlr_output_head_v1_listener listen{
        [](void *p, Head *h, const char *s) { static_cast<Rules *>(p)->heads[h].name = s; },
        skip, skip, skip,
        [](void *p, Head *h, int on) { static_cast<Rules *>(p)->heads[h].enabled = on; },
        skip, skip, skip, skip,
        [](void *p, Head *h) { static_cast<Rules *>(p)->heads.erase(h); },
        skip, skip, skip};
    zwlr_output_head_v1_add_listener(h, &listen, p);
  }
  bool apply(std::string_view display, Mode mode, std::string_view own, bool off) {
    if (!manager) return false;
    if (off && !desk.find(display)) return false;
    auto change = zwlr_output_manager_v1_create_configuration(manager, serial);
    for (auto &[head, m] : heads) {
      // The protocol wants every head named. Hyprland leaves unnamed
      // heads to the person's rules, including changes during Extended.
      if (m.name != display && (own.empty() || m.name != own)) continue;
      if (m.name == own && off) {
        zwlr_output_configuration_v1_disable_head(change, head);
        continue;
      }
      auto next = zwlr_output_configuration_v1_enable_head(change, head);
      if (m.name == display) {
        zwlr_output_configuration_head_v1_set_custom_mode(next, mode.w, mode.h, mode.hz * 1000);
        zwlr_output_configuration_head_v1_set_scale(next, wl_fixed_from_int(mode.scale));
        zwlr_output_configuration_head_v1_set_transform(next, WL_OUTPUT_TRANSFORM_NORMAL);
      }
    }
    int result = 0;
    static const auto failed = [](void *p, Change *) { *static_cast<int *>(p) = -1; };
    static const zwlr_output_configuration_v1_listener answer{
        [](void *p, Change *) { *static_cast<int *>(p) = 1; }, failed, failed};
    zwlr_output_configuration_v1_add_listener(change, &answer, &result);
    zwlr_output_configuration_v1_apply(change);
    // Hyprland applies a pending change before the next frame. On a still
    // screen there may be none. Ask for a redraw without reloading the file.
    auto start = std::chrono::steady_clock::now();
    bool asked = false;
    while (!result && desk.turn(40)) {
      auto elapsed = std::chrono::steady_clock::now() - start;
      if (elapsed > std::chrono::seconds(1)) break;
      if (!result && !asked && elapsed >= std::chrono::milliseconds(35))
        Desktop::request("r/monitors"), asked = true;
    }
    zwlr_output_configuration_v1_destroy(change);
    return result == 1;
  }
  void watchHeads() {
    heads.clear();
    manager = static_cast<Manager *>(wl_registry_bind(desk.registry, desk.management, &zwlr_output_manager_v1_interface, 1));
    static const zwlr_output_manager_v1_listener listen{
        head, [](void *p, Manager *, uint32_t s) { static_cast<Rules *>(p)->serial = s; },
        [](void *p, Manager *) { static_cast<Rules *>(p)->manager = nullptr; }};
    zwlr_output_manager_v1_add_listener(manager, &listen, this);
  }
  int run(const char *display, const char *own) {
    if (!desk.management || !desk.find(display)) return 1;
    watchHeads();
    if (wl_display_roundtrip(desk.d) < 0) return 1;
    Mode mode{};
    bool off = false, redraw = false;
    pollfd fds[]{{0, POLLIN, 0}, {wl_display_get_fd(desk.d), POLLIN, 0}};
    for (;;) {
      if (poll(fds, 2, redraw ? 250 : -1) < 0) {
        if (errno == EINTR) continue;
        break;
      }
      if (fds[1].revents && !desk.turn(0)) return 1;
      // Hyprland can still say enabled as it removes the wl_output.
      if (off && desk.find(own)) return 0;
      if (redraw && !inactive()) Desktop::request("r/monitors"), redraw = false;
      if (!fds[0].revents) continue;
      Mode next;
      if (read(0, &next, sizeof next) != sizeof next) break;
      // A mode change needs a frame. On another tty reuse the display as
      // it is. The host checks its size. Wake capture when drawing resumes.
      if (off && next.w && inactive()) redraw = true;
      else {
        if (next.w) mode = next;
        else if (*own && mode.w) off = true; // only after capture has opened
        else break;
        if (!apply(display, mode, own, off)) break;
      }
      if (write(0, "+", 1) != 1) break;
    }
    // Dropping the manager alone doesn't make Hyprland apply the rules.
    // Enable the monitor without specifying any of its settings.
    if (!off) return 0;
    while (inactive())
      if (!desk.turn(250)) return 0;
    if (!apply(display, mode, own, false)) return 1;
    // Hyprland reports success even when the monitor didn't come on.
    // Its last enabled event can still describe the old state. Ask anew.
    watchHeads();
    auto end = std::chrono::steady_clock::now() + std::chrono::milliseconds(300);
    while (std::chrono::steady_clock::now() < end && desk.turn(30))
      for (auto &[head, m] : heads)
        if (m.name == own && m.enabled && desk.find(own)) return 0;
    return 1;
  }
};
