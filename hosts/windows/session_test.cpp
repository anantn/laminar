// Headless Windows ABI / loopback check. No capture, display, or input APIs.
// Run from an empty test folder with laminar-guard.exe beside the test.
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <windows.h>
#include <future>
#include <memory>
#include <thread>
#include "Live.h"
#include "transaction.h"
#include <cassert>

static void checkGuard() {
  // Never reference the user's actual journal. Exercise the empty-journal
  // path after process death and verify the guard's delay and exit status.
  wchar_t dir[MAX_PATH];
  auto n = GetCurrentDirectoryW(MAX_PATH, dir);
  assert(n && n < MAX_PATH && SetEnvironmentVariableW(L"LOCALAPPDATA", dir));
  assert(!ccd::Journal{ccd::Journal::location()}.exists());
  {
    ccd::Guard normal;
    normal.check();
  }
  // A separate short-lived test parent hands us a handle to its guard
  // before exiting without running any destructors.
  wchar_t path[MAX_PATH];
  assert(GetModuleFileNameW(nullptr, path, MAX_PATH));
  auto cmd = L"\"" + std::wstring(path) + L"\" --parent " + std::to_wstring(GetCurrentProcessId());
  STARTUPINFOW si{};
  si.cb = sizeof(si);
  PROCESS_INFORMATION pi{};
  assert(CreateProcessW(path, cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr,
                        nullptr, &si, &pi));
  CloseHandle(pi.hThread);
  assert(WaitForSingleObject(pi.hProcess, 5000) == WAIT_OBJECT_0);
  DWORD value;
  assert(GetExitCodeProcess(pi.hProcess, &value) && value > 4);
  CloseHandle(pi.hProcess);
  auto child = reinterpret_cast<HANDLE>(uintptr_t(value));
  auto start = GetTickCount64();
  assert(WaitForSingleObject(child, 6500) == WAIT_OBJECT_0);
  auto elapsed = GetTickCount64() - start;
  assert(elapsed < 1000 && GetExitCodeProcess(child, &value) && value == 0);
  CloseHandle(child);
  fprintf(stderr, "PASS guard handshake, disarm and parent death without journal (%llu ms)\n",
          elapsed);
}

int main(int argc, char **argv) {
  if (argc == 3 && !strcmp(argv[1], "--parent")) {
    ccd::Guard guard;
    HANDLE owner = OpenProcess(PROCESS_DUP_HANDLE, FALSE, std::stoul(argv[2])), copy = nullptr;
    assert(owner && DuplicateHandle(GetCurrentProcess(), guard.process, owner, &copy,
                                    SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, 0));
    ExitProcess(DWORD(uintptr_t(copy)));
  }
  checkGuard();
  auto host = live_new(1), viewer = live_new(0);
  live_pairing(host, nullptr, 1);
  Settings a{}, b{};
  uint8_t original[16]{};
  for (int i = 0; i < 4; ++i) {
    bool pc = i == 2;
    bool rotate = i == 1;
    a.width = 3440;
    a.height = 1440;
    a.phone_session = 1;
    b.width = rotate ? 1080 : 1920;
    b.height = rotate ? 1920 : 1080;
    b.pc_screen = rotate ? 2 : pc;
    a.scale = b.scale = 1;
    const char *endpoint = "127.0.0.1:49893";
    const char *code = i ? "" : "80741256";
    auto open =
        std::async(std::launch::async, [&] { return live_open(host, endpoint, code, "", "", &a); });
    assert(live_open(viewer, endpoint, code, "", "", &b) == 1 && open.get() == 1);
    assert(a.width == b.width && a.height == b.height && b.mirror == pc);
    assert(a.phone_session == (rotate ? 2u : unsigned(!pc)) && b.phone_session == a.phone_session);
    assert(a.width == (pc       ? 3440u
                       : rotate ? 1080u
                                : 1920u) &&
           a.height == (pc       ? 1440u
                        : rotate ? 1920u
                                 : 1080u));
    uint8_t guid[16];
    assert(live_display_id(&a, 60, guid) == 1);
    if (!i)
      memcpy(original, guid, 16);
    assert((memcmp(original, guid, 16) == 0) == (i == 0 || i == 3));
    Action action{};
    action.kind = 10;
    assert(live_input(viewer, &action) == 0);
    assert(live_controlling(host, 1) == 1);
    bool sent = false, received = false;
    auto start = GetTickCount64();
    while (GetTickCount64() - start < 3000) {
      assert(live_step(host) >= 0 && live_step(viewer) >= 0);
      if (!sent)
        sent = live_input(viewer, &action) > 0;
      Action out{};
      if (live_input(host, &out) > 0) {
        assert(out.kind == 10);
        received = true;
        break;
      }
      if (pc && GetTickCount64() - start > 500)
        break;
      Sleep(1);
    }
    assert(sent == !pc && received == !pc);
    if (!i)
      assert(live_reconfigure(viewer) == 1);
    live_close(viewer);
    start = GetTickCount64();
    while (live_step(host) >= 0) {
      assert(GetTickCount64() - start < 3000);
      Sleep(1);
    }
    assert(live_reconfigure(host) == (i == 0));
    live_close(host);
  }
  live_free(viewer);
  live_free(host);
  fprintf(stderr, "PASS phone, resize signal, rotation, PC mirror, stable return GUID, control "
                  "gating, action 10\n");
}
