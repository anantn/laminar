// A host whose NVIDIA card refused to encode runs on its second choice. It asks the card again
// between sessions, and ends for its supervisor once the card answers. A process of its own asks
// (`--ask-nvidia`), because ours keeps the NVIDIA libraries as it loaded them.
#pragma once
#include <algorithm>
#include <chrono>
#include <thread>
#ifdef _WIN32
#include <string>
#include <windows.h>
static bool askAgain() {
  wchar_t exe[32768];
  auto n = GetModuleFileNameW(nullptr, exe, 32768);
  if (!n || n == 32768) return false;
  std::wstring line = L"\"" + std::wstring(exe) + L"\" --ask-nvidia";
  STARTUPINFOW si{};
  si.cb = sizeof si;
  PROCESS_INFORMATION pi{};
  if (!CreateProcessW(exe, line.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr, nullptr, &si, &pi)) return false;
  DWORD code = 1;
  if (WaitForSingleObject(pi.hProcess, 20000) == WAIT_OBJECT_0) GetExitCodeProcess(pi.hProcess, &code);
  else TerminateProcess(pi.hProcess, 1);
  CloseHandle(pi.hThread);
  CloseHandle(pi.hProcess);
  return !code;
}
#else
#include <spawn.h>
#include <sys/wait.h>
extern char **environ;
static bool askAgain() { // the other side gives up by itself (alarm)
  char name[] = "laminar", what[] = "--ask-nvidia", *args[]{name, what, nullptr};
  pid_t pid;
  int code = 1;
  return !posix_spawn(&pid, "/proc/self/exe", nullptr, nullptr, args, environ) && waitpid(pid, &code, 0) == pid && !code;
}
#endif
// `idle`: no session now. After a minute, then less and less often, down to once an hour.
template <class Idle, class End> void askLater(Idle idle, End end) {
  std::thread([=] {
    for (auto wait = std::chrono::seconds(60);; wait = std::min(wait * 2, std::chrono::seconds(3600))) {
      std::this_thread::sleep_for(wait);
      while (!idle()) std::this_thread::sleep_for(std::chrono::seconds(1));
      if (!askAgain()) continue;
      while (!idle()) std::this_thread::sleep_for(std::chrono::milliseconds(100));
      end();
    }
  }).detach();
}
