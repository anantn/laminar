// Whether this session shows the lock screen. The question goes to another
// process, so the answer is kept for a quarter of a second.
#pragma once
#include <windows.h>
#include <wtsapi32.h>

// SessionFlags in the answer. 0 is locked and 1 open, since Windows 8.
inline bool saysLocked(const wchar_t *info, DWORD size) {
  auto ex = reinterpret_cast<const WTSINFOEXW *>(info);
  return size >= sizeof *ex && ex->Level == 1 && ex->Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK;
}
inline bool sessionLocked() {
  wchar_t *info = nullptr;
  DWORD size = 0;
  // Unknown counts as open, as it does while nobody is signed in here.
  if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionInfoEx, &info, &size))
    return false;
  bool locked = saysLocked(info, size);
  WTSFreeMemory(info);
  return locked;
}

// Only the session's own thread asks.
inline bool locked() {
  static bool on = false;
  static ULONGLONG at = 0;
  auto now = GetTickCount64();
  if (!at || now - at >= 250) at = now, on = sessionLocked();
  return on;
}
