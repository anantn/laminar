// Only the scratch key and a shared DWORD stand in for the person's settings.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#include "stay.h"
#include <cassert>
#include <string>

static DWORD *current;
static int writes;
static bool supported = true, failSet = false;
static DWORD more = 0; // what a Windows that means something else says after the first DWORD

static BOOL WINAPI fake(UINT action, UINT param, PVOID value, UINT flags) {
  assert(!param && !flags);
  if (action == 0x202A) {
    if (!supported) return FALSE;
    *static_cast<DWORD *>(value) = *current;
    if (more) static_cast<DWORD *>(value)[5] = more;
    return TRUE;
  }
  assert(action == 0x202B && UINT_PTR(value) <= 2);
  ++writes;
  if (failSet) {
    SetLastError(ERROR_ACCESS_DENIED);
    return FALSE;
  }
  *current = DWORD(UINT_PTR(value));
  return TRUE;
}
using Stay = ccd::Stay<fake>;

int main(int argc, char **argv) {
  auto id = std::to_wstring(argc == 2 ? std::stoul(argv[1]) : GetCurrentProcessId());
  auto path = L"Software\\LaminarStayTest" + id;
  auto name = L"Local\\LaminarStayTest" + id;
  HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, sizeof(DWORD), name.c_str());
  assert(mapping && (GetLastError() == ERROR_ALREADY_EXISTS) == (argc == 2));
  current = static_cast<DWORD *>(MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, sizeof(DWORD)));
  assert(current);
  HKEY root;
  if (argc == 2) {
    assert(!RegOpenKeyExW(HKEY_CURRENT_USER, path.c_str(), 0, KEY_READ, &root));
    Stay{root}.keep();
    ExitProcess(42); // The simulated session outlives its host.
  }
  DWORD created;
  assert(!RegCreateKeyExW(HKEY_CURRENT_USER, path.c_str(), 0, nullptr, 0, KEY_ALL_ACCESS, nullptr, &root, &created));
  assert(created == REG_CREATED_NEW_KEY);
  Stay host{root}, other{root};
  auto set = [&](DWORD value) {
    assert(!RegSetKeyValueW(root, Stay::desktop, Stay::setting, REG_DWORD, &value, sizeof value));
  };
  auto check = [&](DWORD live, int stored, int expectedWrites) {
    assert(*current == live && writes == expectedWrites);
    writes = 0;
    DWORD value, size = sizeof value;
    auto error = RegGetValueW(root, Stay::desktop, Stay::setting, RRF_RT_REG_DWORD, nullptr, &value, &size);
    assert(stored < 0 ? error == ERROR_FILE_NOT_FOUND : !error && value == DWORD(stored));
  };

  host.keep();
  check(1, -1, 1);
  host.settle();
  check(0, -1, 1);
  host.settle();
  check(0, -1, 0);
  set(0);
  host.keep();
  check(1, 0, 1);
  host.settle();
  check(0, 0, 1);

  host.keep();
  set(1); // The person chose to leave windows open during the session.
  host.settle();
  check(1, 1, 1);
  host.keep();
  host.settle();
  check(1, 1, 0);
  *current = 0;
  other.settle(); // Recovery also honors a stored 1 when the live value differs.
  check(1, 1, 1);
  host.keep();
  set(0);
  *current = 0; // Settings updated both. No redundant write.
  host.settle();
  check(0, 0, 0);

  set(2);
  *current = 2;
  host.keep();
  check(1, 2, 1);
  host.settle();
  check(2, 2, 1);
  set(0);
  *current = 7; // Not this setting's answer.
  host.keep();
  host.settle();
  check(7, 0, 0);
  *current = 0;
  more = 9;
  host.keep();
  check(0, 0, 0);
  more = 0;

  supported = false;
  host.keep();
  check(0, 0, 0);
  *current = 1;
  host.settle();
  check(1, 0, 0);
  supported = true;
  *current = 0;
  failSet = true;
  host.keep();
  check(0, 0, 1);
  failSet = false;

  assert(!RegDeleteKeyValueW(root, Stay::desktop, Stay::setting));
  wchar_t exe[MAX_PATH];
  assert(GetModuleFileNameW(nullptr, exe, MAX_PATH));
  auto cmd = L"\"" + std::wstring(exe) + L"\" " + id;
  STARTUPINFOW si{};
  si.cb = sizeof si;
  PROCESS_INFORMATION child{};
  assert(CreateProcessW(exe, cmd.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &child));
  DWORD status;
  assert(WaitForSingleObject(child.hProcess, 5000) == WAIT_OBJECT_0);
  assert(GetExitCodeProcess(child.hProcess, &status) && status == 42);
  CloseHandle(child.hThread);
  CloseHandle(child.hProcess);
  check(1, -1, 0); // Only the child wrote.
  Stay{root}.settle();
  check(0, -1, 1);
  Stay{root}.settle();
  check(0, -1, 0);

  host.keep();
  LONG turn = 1;
  host.settle(1, GetTickCount64(), &turn);
  InterlockedIncrement(&turn); // The second host got the displays during the wait.
  other.keep();
  Stay::last.join();
  check(1, -1, 1);
  other.settle(2, GetTickCount64(), &turn);
  Stay::last.join();
  check(0, -1, 1);

  assert(!RegCloseKey(root));
  assert(!RegDeleteTreeW(HKEY_CURRENT_USER, path.c_str()));
  UnmapViewOfFile(current);
  CloseHandle(mapping);
  fprintf(stderr, "PASS missing, 0, 1, 2, other answers, user changes, unsupported, failed set, crash recovery, repeat and second host\n");
}
