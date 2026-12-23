// What Windows says about this session's lock, and how a locked one's answer is
// read. Nothing here locks anything. Run it in the session someone uses.
//   x86_64-w64-mingw32-g++ -std=c++20 -static hosts/windows/locked_test.cpp -lwtsapi32 -o locked-test.exe
#include "locked.h"

#include <cstdio>

static int failures = 0;
static void check(bool ok, const char *what) {
  printf("%s %s\n", ok ? "ok  " : "FAIL", what);
  failures += !ok;
}

int main() {
  wchar_t *info = nullptr;
  DWORD size = 0;
  bool answered = WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSessionInfoEx, &info, &size);
  check(answered && size >= sizeof(WTSINFOEXW), "Windows answers");
  if (!answered) return 1;
  auto ex = reinterpret_cast<WTSINFOEXW *>(info);
  auto &flags = ex->Data.WTSInfoExLevel1.SessionFlags;
  printf("level %lu, session %lu, flags %ld\n", ex->Level, ex->Data.WTSInfoExLevel1.SessionId, flags);
  check(ex->Level == 1 && flags == WTS_SESSIONSTATE_UNLOCK && !saysLocked(info, size), "this session is open");
  // The same answer, as Windows gives it for a locked session.
  flags = WTS_SESSIONSTATE_LOCK;
  check(saysLocked(info, size), "a locked one is noticed");
  flags = WTS_SESSIONSTATE_UNKNOWN;
  check(!saysLocked(info, size), "unknown counts as open");
  check(!saysLocked(info, sizeof(DWORD)), "a short answer isn't read");
  WTSFreeMemory(info);
  // Once a picture this is asked for; it must cost nothing.
  LARGE_INTEGER a, b, f;
  QueryPerformanceFrequency(&f);
  QueryPerformanceCounter(&a);
  for (int i = 0; i < 100; ++i) sessionLocked();
  QueryPerformanceCounter(&b);
  printf("one question takes %.3f ms\n", double(b.QuadPart - a.QuadPart) * 10 / f.QuadPart);
  return failures;
}
