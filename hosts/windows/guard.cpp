#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include "virtual.h"

int main(int argc, char **argv) try {
  if (argc != 2 && argc != 4)
    return 2;
  ccd::require(SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != nullptr,
               "Guard DPI");
  DWORD pid = std::stoul(argv[1]);
  ccd::Name key = L"Local\\LaminarGuard" + std::to_wstring(pid);
  // Acknowledge only after securing the real process handle. The host
  // cannot touch a display until this handshake completes.
  ccd::Handle host(OpenProcess(SYNCHRONIZE, FALSE, pid));
  ccd::Handle done(OpenEventW(SYNCHRONIZE, FALSE, (key + L"Done").c_str()));
  ccd::Handle ready(OpenEventW(EVENT_MODIFY_STATE, FALSE, (key + L"Ready").c_str()));
  ccd::Watch watch(key, false);
  if (!SetEvent(ready.value))
    return 2;
  HANDLE events[] = {done.value, host.value};
  auto rc = WaitForMultipleObjects(2, events, FALSE, INFINITE);
  if (rc == WAIT_OBJECT_0)
    return 0;
  if (rc != WAIT_OBJECT_0 + 1)
    return 2;
  if (argc == 4) {
    window_placement::restoreCursor({std::stol(argv[2]), std::stol(argv[3])});
    return 0;
  }
  ccd::Journal journal{ccd::Journal::location()};
  {
    ccd::Lock lock;
    if (journal.exists()) {
      auto saved = journal.load();
      ccd::attempt([&] { journal.beforeChange(); });
      // Reactivate the physical paths before removing the last active phone.
      // The watchdog is a fallback, not the common-case recovery timer.
      ccd::attempt([&] { watch.restorePrimary(saved); });
      for (int i = 0; i < 2; ++i) {
        ccd::attempt([&] {
          auto &slot = watch.slots[i];
          if (slot.active) { // also one that is off
            if (auto driver = virtual_display::Lease::open())
              driver->remove(slot.guid);
          }
        });
      }
    }
    ccd::System system;
    ccd::restore(journal, system, true);
  }
  // A host starting now must be free to take the displays.
  desktop_icons::settle(journal.file, desktop_icons::location(), desktop_icons::restored);
  return 0;
} catch (...) {
  return 1; // Leave the journal for the next interactive startup.
}
