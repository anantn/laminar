// The renewals of a virtual display, with the real driver: run on a test PC with nobody in a session.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <windows.h>
#include <atomic>
static std::atomic<int> refuse{0}; // so many renewals fail before they reach the driver
static BOOL io(HANDLE h, DWORD c, void *in, DWORD n, void *out, DWORD m, DWORD *got, OVERLAPPED *o);
#define DeviceIoControl io
#include "virtual.h"
#undef DeviceIoControl
static BOOL io(HANDLE h, DWORD c, void *in, DWORD n, void *out, DWORD m, DWORD *got, OVERLAPPED *o) {
  if (c == virtual_display::code(3, FILE_READ_ACCESS | FILE_WRITE_ACCESS) && refuse > 0) {
    --refuse;
    SetLastError(ERROR_GEN_FAILURE);
    return FALSE;
  }
  return DeviceIoControl(h, c, in, n, out, m, got, o);
}

// How long after the first refused renewal it counted as lost, or -1.
static int lost(int refused, bool away = false) {
  auto lease = virtual_display::Lease::open();
  ccd::require(bool(lease), "the driver is missing");
  GUID id{};
  ccd::require(SUCCEEDED(CoCreateGuid(&id)), "GUID");
  ccd::Slot slot{};
  lease->identity(id, slot);
  lease->add(1000, 700, 60);
  Sleep(1500);
  auto began = GetTickCount64();
  refuse = refused;
  if (away)
    ccd::require(virtual_display::Lease::open()->remove(id), "remove");
  while (!lease->gone() && GetTickCount64() - began < 5000)
    Sleep(5);
  refuse = 0;
  int ms = lease->gone() ? int(GetTickCount64() - began) : -1;
  fprintf(stderr, "%d refused%s: %d ms\n", refused, away ? ", display taken away" : "", ms);
  return ms;
}

int main() try {
  int kept = lost(8), all = lost(1000), away = lost(0, true);
  ccd::require(kept == -1, "eight errors ended it");
  ccd::require(all >= 2700 && all < 3600, "errors that go on have to end it when the lease has run out");
  ccd::require(away >= 0 && away < 600, "a display that is gone has to end it at once");
  fprintf(stderr, "PASS renewals: errors that pass, errors that stay, a lost display\n");
  return 0;
} catch (const std::exception &e) {
  fprintf(stderr, "FAIL %s\n", e.what());
  return 1;
}
