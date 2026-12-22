#pragma once
// Detail lines go to the capped log beside the session logs (live_note), not
// the console. The console keeps the start line, a viewer coming and going,
// and errors. Tests that don't link the live library print them instead.
#include <cstdarg>
#include <cstdio>
#ifndef LAMINAR_NOTE_STDERR
#include "Live.h"
#endif
inline void note(const char *format, ...) {
  char text[1024];
  va_list args;
  va_start(args, format);
  vsnprintf(text, sizeof(text), format, args);
  va_end(args);
#ifdef LAMINAR_NOTE_STDERR
  fputs(text, stderr);
#else
  size_t n = 0;
  while (text[n]) n++;
  if (n && text[n - 1] == '\n') text[n - 1] = 0;
  live_note(text);
#endif
}
