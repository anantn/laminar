// A program that takes the mouse the ways games, films and typing do, for held_viewer in
// linux.rs. Windows only. It covers the screen for up to a minute and starts only if nobody
// used the PC for 2 minutes ("now" as a second argument skips that).
//   held_game OUT.txt
// Keys pick what it does: 1 a desktop, 2 a film, 3 typing, 4 a game that reads the mouse itself
// and keeps the cursor in its window, 5 one that doesn't, 6 one that puts the cursor back.
// 9 is a slide show that shows the cursor late, 150 ms after the mouse moves. 8 brings another program to the front on another monitor, with the cursor there.
// Escape is the game's menu, 0 ends it.
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <utility>

static FILE *out;
static HWND w, other;
static RECT all;
static int does = 1, visible = 1, moves, clicks, lost;
static long raw, offsets, absolute, x0 = LONG_MAX, x1 = LONG_MIN;
static ULONGLONG shown, soon;

static void cursor(bool on) {
  if (on != bool(visible)) ShowCursor(on), visible = on;
}
static void begin(int what) {
  POINT p{};
  GetCursorPos(&p);
  fprintf(out, "GAME %d: raw %ld, offsets %ld, absolute %ld, moves %d, clicks %d, lost the front %d times, cursor from %ld to %ld\n", does, raw, offsets, absolute, moves, clicks, lost, x0, x1);
  fflush(out);
  raw = offsets = absolute = moves = clicks = lost = 0, x0 = LONG_MAX, x1 = LONG_MIN, does = what;
  cursor(what < 2 || what == 7 || what == 8), soon = 0;
  ClipCursor(what == 4 ? &all : nullptr);
  if (what == 8) {
    // The nearest monitor beside the main one. Without one this is only a cursor.
    MONITORINFO there{sizeof there, {}, {}, 0};
    for (long x : {all.right + 9, -9L})
      if (auto m = MonitorFromPoint({x, 200}, MONITOR_DEFAULTTONULL); m && !other && GetMonitorInfoW(m, &there)) {
        const auto r = there.rcMonitor;
        other = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, L"LaminarHeld", L"", WS_POPUP | WS_VISIBLE, r.left + 100, r.top + 100, 400, 300, nullptr, nullptr, nullptr, nullptr);
        SetForegroundWindow(other), SetFocus(other), SetCursorPos(r.left + 200, r.top + 200);
        fprintf(out, "GAME another program at %ld,%ld\n", r.left + 100, r.top + 100);
      }
  } else if (other) {
    DestroyWindow(std::exchange(other, nullptr)), SetForegroundWindow(w), SetFocus(w);
  }
}
static LRESULT CALLBACK on(HWND h, UINT m, WPARAM a, LPARAM b) {
  if (m == WM_INPUT) {
    RAWINPUT r;
    UINT n = sizeof r;
    if (GetRawInputData(HRAWINPUT(b), RID_INPUT, &r, &n, sizeof(RAWINPUTHEADER)) != UINT(-1) && r.header.dwType == RIM_TYPEMOUSE) {
      if (r.data.mouse.usFlags & MOUSE_MOVE_ABSOLUTE) ++absolute;
      else raw += r.data.mouse.lLastX;
    }
  } else if (m == WM_MOUSEMOVE) {
    ++moves;
    if (does == 2 || does == 3) cursor(true), shown = GetTickCount64();
    if (does == 9 && !soon) soon = GetTickCount64() + 150;
    x0 = std::min(x0, long(short(LOWORD(b)))), x1 = std::max(x1, long(short(LOWORD(b))));
  } else if (m == WM_LBUTTONDOWN) {
    ++clicks;
  } else if (m == WM_ACTIVATEAPP && !a) {
    ++lost;
  } else if (m == WM_KEYDOWN && !(b & 1 << 30)) {
    if ((a >= '1' && a <= '6') || a == '8' || a == '9') begin(int(a - '0'));
    if (a == VK_ESCAPE) begin(7);
    if (a == '0') begin(0), PostQuitMessage(0);
    if (does == 3) cursor(false);
  } else if (m == WM_PAINT) {
    PAINTSTRUCT ps;
    FillRect(BeginPaint(h, &ps), &ps.rcPaint, HBRUSH(GetStockObject(GRAY_BRUSH)));
    EndPaint(h, &ps);
  }
  return DefWindowProcW(h, m, a, b);
}
int main(int n, char **v) {
  LASTINPUTINFO last{sizeof last, 0};
  if (n < 2 || !(out = fopen(v[1], "w"))) return 2;
  if (n < 3 && (!GetLastInputInfo(&last) || GetTickCount() - last.dwTime < 120000)) return fputs("somebody is at this PC\n", out), fclose(out), 3;
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  all = {0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)};
  WNDCLASSW c{};
  c.lpfnWndProc = on, c.lpszClassName = L"LaminarHeld", c.hCursor = LoadCursor(nullptr, IDC_ARROW);
  RegisterClassW(&c);
  w = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, L"LaminarHeld", L"", WS_POPUP | WS_VISIBLE, 0, 0, all.right, all.bottom, nullptr, nullptr, nullptr, nullptr);
  SetForegroundWindow(w), SetFocus(w);
  RAWINPUTDEVICE mouse{1, 2, 0, w};
  RegisterRawInputDevices(&mouse, 1, sizeof mouse);
  const auto end = GetTickCount64() + 60000;
  const POINT middle{all.right / 2, all.bottom / 2};
  // Also ends 5 s after the last input: the viewer left while a game held the mouse.
  for (MSG m; GetTickCount64() < end && (does < 4 || does > 6 || (GetLastInputInfo(&last) && GetTickCount() - last.dwTime < 5000)); Sleep(8)) {
    while (PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE)) {
      if (m.message == WM_QUIT) return ClipCursor(nullptr), fclose(out), 0;
      DispatchMessageW(&m);
    }
    if (does == 2 && visible && GetTickCount64() - shown > 1500) cursor(false);
    if (does == 9 && soon && GetTickCount64() > soon) cursor(true);
    if (does == 6) {
      POINT p{};
      GetCursorPos(&p), offsets += p.x - middle.x;
      if (p.x != middle.x || p.y != middle.y) SetCursorPos(middle.x, middle.y);
    }
  }
  begin(7), DestroyWindow(w), Sleep(200);
  CURSORINFO is{sizeof is, 0, nullptr, {}};
  RECT clip{};
  GetCursorInfo(&is), GetClipCursor(&clip);
  fprintf(out, "GAME left while held: cursor %s at %ld,%ld, free from %ld to %ld\n", is.flags == CURSOR_SHOWING ? "shown" : "NOT shown", is.ptScreenPos.x, is.ptScreenPos.y, clip.left, clip.right);
  return fclose(out), 0;
}
