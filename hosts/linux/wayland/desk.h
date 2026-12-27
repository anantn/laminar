// A connection to the person's Wayland desktop: its monitors, and the interfaces of
// Hyprland, Sway and others of their kind that capture a monitor and take input.
#pragma once
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <memory>
#include <poll.h>
#include <string>
#include <string_view>
#include <tuple>
#include <vector>
#include <wayland-client.h>
#include "ext-image-capture-source-v1.h"
#include "ext-image-copy-capture-v1.h"
#include "virtual-keyboard-unstable-v1.h"
#include "wlr-virtual-pointer-unstable-v1.h"
#include "xdg-output-unstable-v1.h"

struct Desk {
  struct Output {
    uint32_t name = 0; // in the registry
    wl_output *it = nullptr;
    zxdg_output_v1 *place = nullptr;
    std::string id;           // such as DP-1
    int x = 0, y = 0;         // in the desktop's own units, as are the next two
    int width = 0, height = 0;
    unsigned w = 0, h = 0;    // in dots
    int transform = 0;
    int hz = 60000;           // thousandths
    auto pixels() const { return transform & 1 ? std::pair{h, w} : std::pair{w, h}; }
    auto geometry() const { return std::tuple{x, y, width, height, w, h, transform, hz}; }
    ~Output() {
      if (place) zxdg_output_v1_destroy(place);
      if (it) wl_output_destroy(it);
    }
  };
  wl_display *d = nullptr;
  wl_registry *registry = nullptr;
  bool dataControl = false;
  bool hyprland = false; // it announces protocols of its own
  uint32_t management = 0;
  wl_shm *shm = nullptr;
  wl_seat *seat = nullptr;
  uint32_t seatHas = 0;
  zxdg_output_manager_v1 *places = nullptr;
  ext_image_copy_capture_manager_v1 *capture = nullptr;
  ext_output_image_capture_source_manager_v1 *sources = nullptr;
  zwlr_virtual_pointer_manager_v1 *pointers = nullptr;
  zwp_virtual_keyboard_manager_v1 *keyboards = nullptr;
  std::vector<std::unique_ptr<Output>> outputs;

  explicit Desk(const char *name = nullptr) : d(wl_display_connect(name)) {
    if (!d) return;
    registry = wl_display_get_registry(d);
    static const wl_registry_listener listen{added, removed};
    wl_registry_add_listener(registry, &listen, this);
    wl_display_roundtrip(d); // what there is
    for (auto &o : outputs) placed(*o);
    wl_display_roundtrip(d); // what it says about itself
  }
  Desk(const Desk &) = delete;
  ~Desk() {
    outputs.clear();
    if (d) wl_display_disconnect(d); // frees the rest with it
  }
  // What a desktop lacks for this host, or empty.
  std::string lacks() const {
    std::string s;
    auto need = [&](const void *has, const char *what) {
      if (!has) s += (s.empty() ? "" : ", ") + std::string(what);
    };
    if (!d) return "a Wayland connection";
    need(capture, "ext-image-copy-capture-v1");
    need(sources, "ext-image-capture-source-v1");
    need(pointers, "wlr-virtual-pointer-v1");
    need(keyboards, "virtual-keyboard-v1");
    need(seat, "a seat");
    return s;
  }
  Output *find(std::string_view id) const {
    for (auto &o : outputs)
      if (o->id == id) return o.get();
    return id.empty() && !outputs.empty() ? outputs[0].get() : nullptr;
  }
  // Handles what has come, and waits up to this long for more. False once the desktop is gone.
  bool turn(int ms) {
    while (wl_display_prepare_read(d))
      if (wl_display_dispatch_pending(d) < 0) return false;
    if (wl_display_flush(d) < 0 && errno != EAGAIN) return wl_display_cancel_read(d), false;
    pollfd p{wl_display_get_fd(d), POLLIN, 0};
    if (poll(&p, 1, ms) > 0) {
      if (wl_display_read_events(d) < 0) return false;
    } else wl_display_cancel_read(d);
    return wl_display_dispatch_pending(d) >= 0;
  }

private:
  template <class T> static void take(T *&to, wl_registry *r, uint32_t name, const wl_interface &what, uint32_t has, uint32_t most) {
    if (!to) to = static_cast<T *>(wl_registry_bind(r, name, &what, std::min(has, most)));
  }
  static void added(void *self, wl_registry *r, uint32_t name, const char *is, uint32_t v) {
    auto &me = *static_cast<Desk *>(self);
    std::string_view s = is;
    if (s.starts_with("hyprland_")) me.hyprland = true;
    if (s == "ext_data_control_manager_v1") me.dataControl = true;
    else if (s == "zwlr_output_manager_v1") me.management = name;
    else if (s == wl_shm_interface.name) take(me.shm, r, name, wl_shm_interface, v, 1);
    else if (s == zxdg_output_manager_v1_interface.name) take(me.places, r, name, zxdg_output_manager_v1_interface, v, 3);
    else if (s == ext_image_copy_capture_manager_v1_interface.name) take(me.capture, r, name, ext_image_copy_capture_manager_v1_interface, v, 1);
    else if (s == ext_output_image_capture_source_manager_v1_interface.name) take(me.sources, r, name, ext_output_image_capture_source_manager_v1_interface, v, 1);
    else if (s == zwlr_virtual_pointer_manager_v1_interface.name) take(me.pointers, r, name, zwlr_virtual_pointer_manager_v1_interface, v, 2);
    else if (s == zwp_virtual_keyboard_manager_v1_interface.name) take(me.keyboards, r, name, zwp_virtual_keyboard_manager_v1_interface, v, 1);
    else if (s == wl_seat_interface.name && !me.seat) {
      take(me.seat, r, name, wl_seat_interface, v, 5);
      static const wl_seat_listener listen{[](void *self, wl_seat *, uint32_t has) { static_cast<Desk *>(self)->seatHas = has; },
                                           [](void *, wl_seat *, const char *) {}};
      wl_seat_add_listener(me.seat, &listen, self);
    } else if (s == wl_output_interface.name && v >= 4) {
      auto o = std::make_unique<Output>();
      o->name = name;
      take(o->it, r, name, wl_output_interface, v, 4);
      static const wl_output_listener listen{
          [](void *o, wl_output *, int32_t, int32_t, int32_t, int32_t, int32_t, const char *, const char *, int32_t t) { static_cast<Output *>(o)->transform = t; },
          [](void *o, wl_output *, uint32_t flags, int32_t w, int32_t h, int32_t hz) {
            if (flags & WL_OUTPUT_MODE_CURRENT) static_cast<Output *>(o)->w = w, static_cast<Output *>(o)->h = h, static_cast<Output *>(o)->hz = hz;
          },
          [](void *, wl_output *) {},
          [](void *, wl_output *, int32_t) {},
          [](void *o, wl_output *, const char *id) { static_cast<Output *>(o)->id = id; },
          [](void *, wl_output *, const char *) {}};
      wl_output_add_listener(o->it, &listen, o.get());
      me.outputs.push_back(std::move(o));
      if (me.places) me.placed(*me.outputs.back());
    }
  }
  static void removed(void *self, wl_registry *, uint32_t name) {
    std::erase_if(static_cast<Desk *>(self)->outputs, [&](auto &o) { return o->name == name; });
  }
  void placed(Output &o) {
    if (!places || o.place) return;
    o.place = zxdg_output_manager_v1_get_xdg_output(places, o.it);
    static const zxdg_output_v1_listener listen{
        [](void *o, zxdg_output_v1 *, int32_t x, int32_t y) { static_cast<Output *>(o)->x = x, static_cast<Output *>(o)->y = y; },
        [](void *o, zxdg_output_v1 *, int32_t w, int32_t h) { static_cast<Output *>(o)->width = w, static_cast<Output *>(o)->height = h; },
        [](void *, zxdg_output_v1 *) {},
        [](void *, zxdg_output_v1 *, const char *) {},
        [](void *, zxdg_output_v1 *, const char *) {}};
    zxdg_output_v1_add_listener(o.place, &listen, &o);
  }
};
