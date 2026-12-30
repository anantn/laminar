#pragma once
#include <windows.h>
#include <algorithm>
#include <iterator>
#include <thread>
#include "icons.h"
#include "note.h"

namespace ccd {
template <auto spi = SystemParametersInfoW> struct Stay {
  HKEY user = HKEY_CURRENT_USER;
  static constexpr auto desktop = L"Control Panel\\Desktop";
  static constexpr auto setting = L"MonitorRemovalRecalcBehavior";

  // Windows 11 Settings uses 0x202A to read and 0x202B to set monitor removal behavior.
  // 0 minimizes windows (default), 1 leaves them open. Zero flags change only this session.
  // In no public header: seen in SettingsHandlers_PCDisplay.dll and tried on 26H2, build 26300.9457.
  void apply(DWORD value) const {
    // Another Windows may mean something else by the number, and answer with more.
    DWORD answer[16]{};
    if (!spi(0x202A, 0, answer, 0) || answer[0] > 2 ||
        std::any_of(answer + 1, std::end(answer), [](DWORD d) { return d; }))
      return;
    if (answer[0] != value &&
        !spi(0x202B, 0, reinterpret_cast<void *>(UINT_PTR(value)), 0))
      note("Keeping windows open: could not set monitor removal behavior to %lu (error %lu)\n", value, GetLastError());
  }
  void keep() const { apply(1); }
  void putBack() const {
    DWORD value = 0, size = sizeof value;
    auto error = RegGetValueW(user, desktop, setting, RRF_RT_REG_DWORD, nullptr, &value, &size);
    if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND)
      apply(0);
    else if (!error && size == sizeof value)
      apply(value);
  }
  static constexpr ULONGLONG wait = 2000;
  static inline std::jthread last;
  void settle(LONG number = 0, ULONGLONG verified = 0, LONG *turn = desktop_icons::turn()) const {
    // Windows can still answer a removal 0.7 s after the layout looks right, a slow PC later.
    // A new host advances the turn under NoteLock before it calls keep().
    if (number && GetTickCount64() - verified < wait) {
      try {
        if (last.joinable()) last.detach();
        last = std::jthread([self = *this, number, verified, turn] {
          auto elapsed = GetTickCount64() - verified;
          if (elapsed < wait)
            Sleep(DWORD(wait - elapsed));
          desktop_icons::NoteLock lock;
          if (lock.held() && InterlockedCompareExchange(turn, 0, 0) == number)
            self.putBack();
        });
        return;
      } catch (...) {
        note("Keeping windows open: could not wait for the displays\n");
      }
    }
    putBack();
  }
};
} // namespace ccd
