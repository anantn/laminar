// Run on a signed-in desktop. Only the two children move, on the current monitors.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include "topology.h"
using namespace ccd;

static constexpr auto kind = L"LaminarLateTest";
static constexpr UINT move = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;

static LRESULT CALLBACK window(HWND w, UINT msg, WPARAM seconds, LPARAM shift) {
  if (msg == WM_APP) {
    ReplyMessage(1); // The parent can start the restore now.
    Sleep(DWORD(seconds) * 1000);
    if (shift) {
      RECT r{};
      GetWindowRect(w, &r);
      SetWindowPos(w, nullptr, r.left + int(shift), r.top, 0, 0, move);
    }
    return 0;
  }
  if (msg == WM_TIMER || msg == WM_DESTROY)
    PostQuitMessage(0);
  return DefWindowProcW(w, msg, seconds, shift);
}

static int child() {
  WNDCLASSW c{};
  c.hInstance = GetModuleHandleW(nullptr);
  c.lpszClassName = kind;
  c.lpfnWndProc = window;
  require(RegisterClassW(&c), "Window class");
  RECT work{};
  require(SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0), "Work area");
  HWND w = CreateWindowExW(WS_EX_NOACTIVATE, kind, std::to_wstring(GetCurrentProcessId()).c_str(),
                           WS_OVERLAPPEDWINDOW, work.left + 32, work.top + 48, 320, 200,
                           nullptr, nullptr, c.hInstance, nullptr);
  require(w && SetTimer(w, 1, 25000, nullptr), "Child window");
  ShowWindow(w, SW_SHOWNOACTIVATE);
  MSG msg;
  while (GetMessageW(&msg, nullptr, 0, 0) > 0)
    DispatchMessageW(&msg);
  return 0;
}

struct Child {
  HWND w = nullptr;
  RECT home{};
  Child() {
    wchar_t exe[MAX_PATH];
    auto n = GetModuleFileNameW(nullptr, exe, MAX_PATH);
    require(n && n < MAX_PATH, "Test path");
    Name cmd = L"\"" + Name(exe) + L"\" --child";
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};
    require(CreateProcessW(exe, cmd.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &si, &pi),
            "Start child");
    CloseHandle(pi.hThread);
    Handle process(pi.hProcess);
    auto title = std::to_wstring(pi.dwProcessId);
    for (int i = 0; i < 250 && WaitForSingleObject(process.value, 20) == WAIT_TIMEOUT; ++i) {
      w = FindWindowW(kind, title.c_str());
      DWORD pid{};
      if (w && GetWindowThreadProcessId(w, &pid) && pid == pi.dwProcessId && IsWindowVisible(w) &&
          GetWindowRect(w, &home))
        return;
    }
    throw std::runtime_error("Child not ready");
  }
  ~Child() { PostMessageW(w, WM_CLOSE, 0, 0); }
  bool at(int shift) const {
    RECT want = home, now{};
    OffsetRect(&want, shift, 0);
    return GetWindowRect(w, &now) && EqualRect(&want, &now);
  }
  void busy(int seconds, int shift) {
    require(SetWindowPos(w, nullptr, home.left + 80, home.top, 0, 0, move) && at(80), "Move away");
    DWORD_PTR ready = 0;
    require(SendMessageTimeoutW(w, WM_APP, seconds, shift, SMTO_ABORTIFHUNG, 1000, &ready) && ready,
            "Child did not start its wait");
  }
};

// Never submit a display change, even if a monitor goes away during the test.
struct Fixed {
  Config active() { return query(); }
  Config available() { return query(); }
  void apply(const Config &) { throw std::runtime_error("Monitors changed"); }
  void database(const Config &c) { apply(c); }
  void wait() {}
};

static void round(bool shifted) {
  Child first, second;
  auto saved = query();
  Desktop desk;
  require(desk.remember(first.w, saved, saved) && desk.remember(second.w, saved, saved), "Remember");
  wchar_t temp[MAX_PATH];
  DWORD n = GetTempPathW(MAX_PATH, temp);
  require(n && n < MAX_PATH && SetEnvironmentVariableW(L"LOCALAPPDATA", nullptr), "Hide icon note");
  Journal j{Name(temp) + kind + std::to_wstring(GetCurrentProcessId()) + L".bin"};
  j.save(saved, desk);
  first.busy(3, 0);
  second.busy(2, 80); // Move again before answering the next message.
  Fixed fixed;
  auto began = GetTickCount64();
  restore(j, fixed, shifted);
  require(GetTickCount64() - began < 1500 && first.at(80) && second.at(80), "Restore held up");
  auto worker = desktop_icons::watch(j.file);
  if (worker.joinable())
    worker.join();
  // Give both children time to answer even on a build without a watcher.
  for (auto w : {first.w, second.w})
    require(SendMessageTimeoutW(w, WM_NULL, 0, 0, SMTO_BLOCK, 5000, nullptr), "Child still busy");
  require(first.at(0), "Window not put back late");
  // Windows moves a window as it wakes up when the monitors have changed, and then that isn't its last place.
  require(second.at(shifted ? 0 : 160), shifted ? "Not put back after Windows' move" : "Program's move lost");
}

int main(int argc, char **argv) try {
  require(SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2), "DPI");
  if (argc == 2 && !strcmp(argv[1], "--child"))
    return child();
  round(false);
  round(true);
  fprintf(stderr, "PASS prompt return, late restore, move meanwhile, with and without a change of the monitors\n");
  return 0;
} catch (const std::exception &e) {
  fprintf(stderr, "FAIL %s\n", e.what());
  return 1;
}
