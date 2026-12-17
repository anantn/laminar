#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <windns.h>
#include <bcrypt.h>
#include <algorithm>
#include <fstream>
#include <future>
#include <memory>
#include <vector>
#include <stdexcept>
#include <string>
#include <thread>
#include "Live.h"
#define LAMINAR_INPUT_TEST
#include "input.h"
#include "virtual.h"

// Interactive test only. Never fall back to a physical monitor.
struct TestWindow {
  HWND w = nullptr;
  RECT clip{}, original{};
  bool clipped = false;
  static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM a, LPARAM b) {
    if (m == WM_PAINT) {
      PAINTSTRUCT ps;
      HDC dc = BeginPaint(w, &ps);
      RECT r;
      GetClientRect(w, &r);
      // Deterministic gradient with text, a grid and a distinct last row.
      for (long y = 0; y < r.bottom; ++y) {
        RECT line{0, y, r.right, y + 1};
        SetDCBrushColor(dc,
                        y == r.bottom - 1 ? RGB(255, 255, 0) : RGB(y * 160 / r.bottom, 75, 130));
        FillRect(dc, &line, (HBRUSH)GetStockObject(DC_BRUSH));
      }
      SetBkMode(dc, TRANSPARENT);
      SetTextColor(dc, RGB(255, 255, 255));
      for (long x = 8; x < r.right; x += 240)
        for (long y = 8; y < r.bottom; y += 110)
          TextOutW(dc, x, y, L"Laminar GEST1 0123456789", 23);
      EndPaint(w, &ps);
      return 0;
    }
    if ((m >= WM_MOUSEFIRST && m <= WM_MOUSELAST) || (m >= WM_KEYFIRST && m <= WM_KEYLAST)) {
      fprintf(stderr, "owned t=%llu msg=%04x data=%04x x=%d y=%d\n", GetTickCount64(), m,
              unsigned(a), short(LOWORD(b)), short(HIWORD(b)));
      return 0;
    }
    if (m == WM_CONTEXTMENU)
      return 0;
    return DefWindowProcW(w, m, a, b);
  }
  void pump() {
    MSG m;
    while (PeekMessageW(&m, w, 0, 0, PM_REMOVE)) {
      TranslateMessage(&m);
      DispatchMessageW(&m);
    }
  }
  void open(HMONITOR monitor, bool control) {
    MONITORINFO i{};
    i.cbSize = sizeof(i);
    if (!GetMonitorInfoW(monitor, &i) || i.dwFlags & MONITORINFOF_PRIMARY)
      throw std::runtime_error("virtual target required");
    RECT r = i.rcMonitor;
    WNDCLASSW c{};
    c.style = CS_DBLCLKS;
    c.lpfnWndProc = proc;
    c.hInstance = GetModuleHandleW(nullptr);
    c.lpszClassName = L"LaminarGEST1";
    if (!RegisterClassW(&c))
      throw std::runtime_error("class");
    w = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, c.lpszClassName, L"Laminar GEST1",
                        WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, nullptr,
                        nullptr, c.hInstance, nullptr);
    if (!w || MonitorFromWindow(w, MONITOR_DEFAULTTONULL) != monitor)
      throw std::runtime_error("window");
    ShowWindow(w, control ? SW_SHOW : SW_SHOWNOACTIVATE);
    UpdateWindow(w);
    pump();
    fprintf(stderr, "test window dpi=%u\n", GetDpiForWindow(w));
    if (control) {
      SetForegroundWindow(w);
      SetFocus(w);
      pump();
      RECT actual{};
      clip = r;
      InflateRect(&clip, -32, -32);
      LASTINPUTINFO li{sizeof(li), 0};
      if (!GetLastInputInfo(&li) || GetTickCount() - li.dwTime < 600000 ||
          GetForegroundWindow() != w || GetFocus() != w || !GetWindowRect(w, &actual) ||
          !EqualRect(&actual, &r) || !GetClipCursor(&original) ||
          !PtInRect(&original, {clip.left, clip.top}) ||
          !PtInRect(&original, {clip.right - 1, clip.bottom - 1}) || !ClipCursor(&clip))
        throw std::runtime_error("unsafe input target");
      clipped = true;
      pump();
    }
  }
  ~TestWindow() {
    pump();
    if (clipped)
      fprintf(stderr, "unclip %d\n", ClipCursor(nullptr));
    if (w)
      DestroyWindow(w);
  }
};

int main() try {
  DWORD session, size;
  HANDLE token;
  TOKEN_ELEVATION elevation{};
  LASTINPUTINFO li{sizeof(li), 0};
  if (!ProcessIdToSessionId(GetCurrentProcessId(), &session) || session != 1 ||
      !OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token) ||
      !GetTokenInformation(token, TokenElevation, &elevation, sizeof(elevation), &size) ||
      elevation.TokenIsElevated || !GetLastInputInfo(&li) || GetTickCount() - li.dwTime < 600000)
    return 2;
  CloseHandle(token);
  if (!SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2))
    return 3;
  auto lease = openVirtualDisplay();
  if (!lease)
    return 4;
  auto monitor = lease->attach(1920, 1080, 60);
  TestWindow w;
  w.open(monitor, true);
  DesktopInput sink(monitor, w.w, w.clip);
  auto wait = [&](DWORD ms) {
    auto end = GetTickCount64() + ms;
    do {
      w.pump();
      lease->check();
      Sleep(4);
    } while (GetTickCount64() < end);
  };
  auto send = [&](int kind, WORD button = 0, int x = 0, int y = 0) {
    if (!sink.apply({kind, x, y, 0, 0, button, 0, 0}))
      throw std::runtime_error("refused");
    w.pump();
  };
  send(8, 0, 32768, 32768);
  wait(80);
  send(2);
  wait(80);
  send(2);
  wait(80);
  send(6, 1);
  wait(40);
  send(1, 0, 30, 20);
  wait(80);
  send(7, 1);
  wait(80);
  send(2, 2);
  wait(80);
  send(6);
  send(1, 0, 40, 10);
  for (int i = 0; i < 10; ++i) {
    wait(500);
    send(1);
    fprintf(stderr, "heartbeat %llu\n", GetTickCount64());
  }
  wait(2350);
  return 0;
} catch (const std::exception &e) {
  fprintf(stderr, "%s\n", e.what());
  return 1;
}
