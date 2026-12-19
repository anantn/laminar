// Loopback-only recording peer. No screen or input APIs.
#include "Live.h"
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static int prompt(int event, const char *text, uint32_t seconds) {
  if (event == 1) {
    puts(text);
    fflush(stdout);
  }
  return 1;
}

int main(void) {
  Live *l = live_new(1);
  Settings s = {.scale = 1};
  live_pairing(l, prompt, 1);
  live_show_code(l);
  mach_timebase_info_data_t tb;
  mach_timebase_info(&tb);
  if (live_open(l, "127.0.0.1:49861", "", "", "", &s) < 1)
    return 1;
  uint32_t *buf = calloc(s.width * s.height, 4);
  for (unsigned y = 0; y < s.height; y++)
    for (unsigned x = 0; x < s.width; x++) {
      unsigned grid = (x % 144 < 2 || y % 144 < 2) ? 0x0b141e : 0;
      buf[y * s.width + x] = 0xff102138 + grid + (x * 40 / s.width) + (y * 32 / s.height) * 256;
    }
  int rc, sent = 0;
  float x = 0.5f, y = 0.5f;
  while ((rc = live_step(l)) >= 0) {
    if (rc && !sent) {
      live_controlling(l, 1);
      live_pointer(l, x, y);
      if (live_frame(l, (uint8_t *)buf, s.width * 4, mach_absolute_time() * tb.numer / tb.denom,
                     5) < 0)
        return 2;
      sent = 1;
    }
    Action a;
    while (live_input(l, &a) > 0) {
      printf("%d %d %d %d %d %u %u %llu\n", a.kind, a.x, a.y, a.phase, a.momentum, a.key,
             a.modifiers, a.input_seq);
      fflush(stdout);
      if (a.kind == 1 || a.kind == 8) {
        x = a.kind == 1 ? x + (float)a.x / (s.width - 1) : a.x / 65535.f;
        y = a.kind == 1 ? y + (float)a.y / (s.height - 1) : a.y / 65535.f;
        live_pointer(l, x, y);
      }
    }
    usleep(1000);
  }
  free(buf);
  live_free(l);
}
