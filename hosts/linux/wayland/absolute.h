// The portal checks NotifyPointerMotionAbsolute against the size it gave
// before PipeWire negotiated the display (on GNOME, zero). Its EIS connection
// gives us the actual rectangle, including scale and offset.
#pragma once
#include "portal.h"
#ifdef HAVE_LIBEI
#include <libei.h>

struct Mapped : Asked {
  using Asked::Asked;
  ei *sender = nullptr;
  ei_device *device = nullptr;
  ei_region *region = nullptr;
  std::string mapping;
  ~Mapped() { if (sender) ei_unref(sender); }
  bool open(Portal &portal) {
    sd_bus_message *reply = nullptr;
    int fd = -1;
    if (sd_bus_call_method(portal.bus, Portal::name, Portal::path, Portal::remote, "ConnectToEIS", nullptr, &reply,
                           "oa{sv}", portal.session.c_str(), 0) >= 0 && sd_bus_message_read(reply, "h", &fd) > 0)
      fd = fcntl(fd, F_DUPFD_CLOEXEC, 3);
    sd_bus_message_unref(reply);
    if (fd < 0) return false;
    mapping = portal.screens.front().id;
    sender = ei_new_sender(nullptr);
    if (!sender) return close(fd), false;
    ei_configure_name(sender, "Laminar");
    if (ei_setup_backend_fd(sender, fd) < 0) return false;
    pollfd p{ei_get_fd(sender), POLLIN, 0};
    for (int i = 0; i < 40 && !device; ++i) {
      poll(&p, 1, 25);
      dispatch();
    }
    return device;
  }
  void dispatch() {
    if (!sender) return;
    ei_dispatch(sender);
    while (auto e = ei_get_event(sender)) {
      auto type = ei_event_get_type(e);
      if (type == EI_EVENT_SEAT_ADDED) ei_seat_bind_capabilities(ei_event_get_seat(e), EI_DEVICE_CAP_POINTER_ABSOLUTE, EI_DEVICE_CAP_BUTTON, nullptr);
      if (type == EI_EVENT_DEVICE_RESUMED) {
        auto d = ei_event_get_device(e);
        if (ei_device_has_capability(d, EI_DEVICE_CAP_POINTER_ABSOLUTE))
          for (size_t i = 0; auto r = ei_device_get_region(d, i); ++i) {
            auto id = ei_region_get_mapping_id(r);
            if (id && id == mapping) {
              device = d, region = r;
              ei_device_start_emulating(d, 1);
              break;
            }
          }
      }
      if ((type == EI_EVENT_DEVICE_PAUSED || type == EI_EVENT_DEVICE_REMOVED) && ei_event_get_device(e) == device) device = nullptr;
      ei_event_unref(e);
    }
  }
  void place(double x, double y) override {
    if (!sender) return Asked::place(x, y);
    if (device) {
      ei_device_pointer_motion_absolute(device, ei_region_get_x(region) + x * ei_region_get_width(region) / w,
                                      ei_region_get_y(region) + y * ei_region_get_height(region) / h);
      ei_device_frame(device, ei_now(sender));
    }
  }
  void click(unsigned n, bool down) override {
    if (device && ei_device_has_capability(device, EI_DEVICE_CAP_BUTTON)) {
      ei_device_button_button(device, button(n), down);
      ei_device_frame(device, ei_now(sender));
    } else Asked::click(n, down);
  }
};
#else
struct Mapped : Asked {
  using Asked::Asked;
  bool open(Portal &) { return false; }
  void dispatch() {}
};
#endif
