// Windows' own pointer in large sizes, on a real desktop: cursor_test SIZE [SECONDS]
// Shows each cursor at 300,300 and draws what a viewer gets beside it, its click point at
// 800,300, so a picture of the screen shows whether both match. Then it changes shapes
// 60 times and says how long a report takes. It changes Windows' size setting and arrow and
// puts them back at the end, so only run it on a PC that goes back to a snapshot.
//   x86_64-w64-mingw32-g++ -std=c++20 -O2 -static -Icore/live/include hosts/windows/cursor_test.cpp -lgdi32 -ladvapi32 -o out/win/cursor_test.exe
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <memory>
#include <string>
#include <type_traits>
#include <vector>
#include "Live.h"
#include "held.h"
struct DesktopInput {
  Held::State look(bool, bool, POINT, bool *, bool) { return Held::Shown; }
  void report(Live *) {}
  bool observe(POINT) { return true; }
};
#include "cursor.h"

static Sprite got;
static std::vector<uint8_t> pixels;
static int sent;
extern "C" int32_t live_sprite(Live *, Sprite *s, uint8_t *p) {
  got = *s, pixels.assign(p, p + s->width * s->height * 4), ++sent;
  return 1;
}
extern "C" int32_t live_pointer(Live *, float, float) { return 1; }

static HCURSOR now;
static LRESULT CALLBACK on(HWND w, UINT m, WPARAM a, LPARAM b) {
  if (m == WM_SETCURSOR) return SetCursor(now), TRUE;
  return DefWindowProcW(w, m, a, b);
}
static void wait(DWORD ms) {
  const auto end = GetTickCount64() + ms;
  do {
    MSG m;
    while (PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE)) DispatchMessageW(&m);
    Sleep(1);
  } while (GetTickCount64() < end);
}
int main(int argc, char **argv) {
  setbuf(stdout, nullptr);
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  const int size = argc > 1 ? atoi(argv[1]) : 256, seconds = argc > 2 ? atoi(argv[2]) : 3;
  DWORD before = 32;
  SystemParametersInfoW(0x2028, 0, &before, 0);
  auto set = [](DWORD n) { SystemParametersInfoW(0x2029, 0, reinterpret_cast<void *>(UINT_PTR(n)), SPIF_SENDCHANGE); };
  set(size);
  WNDCLASSW c{};
  c.lpfnWndProc = on, c.lpszClassName = L"LaminarCursorTest", c.hbrBackground = HBRUSH(GetStockObject(WHITE_BRUSH));
  RegisterClassW(&c);
  auto w = CreateWindowExW(WS_EX_TOPMOST, c.lpszClassName, L"Laminar cursor test", WS_POPUP | WS_VISIBLE, 0, 0, 1280, 800, nullptr, nullptr, nullptr, nullptr);
  SetForegroundWindow(w);
  // Windows shows no pointer after its start until a mouse moves.
  INPUT nudge{};
  nudge.type = INPUT_MOUSE, nudge.mi.dx = 1, nudge.mi.dwFlags = MOUSEEVENTF_MOVE;
  SendInput(1, &nudge, sizeof nudge), wait(100);
  SetCursorPos(300, 300);
  const auto monitor = MonitorFromWindow(w, MONITOR_DEFAULTTOPRIMARY);
  Cursor cursor;
  const std::pair<const char *, int> all[]{{"arrow", 32512}, {"text bar", 32513}, {"hand", 32649}, {"move", 32646}, {"busy", 32514}};
  for (auto [name, id] : all) {
    now = LoadCursorW(nullptr, MAKEINTRESOURCEW(id));
    SetCursor(now), wait(300);
    cursor.report(nullptr, monitor, false, nullptr);
    if (!got.width) return puts("FAIL no pointer is showing"), set(before), 1;
    ICONINFO small{};
    GetIconInfo(now, &small);
    DeleteObject(small.hbmMask), DeleteObject(small.hbmColor);
    printf("%s: %ux%u, click point %u,%u; the small one says %lu,%lu\n", name, got.width, got.height, got.hot_x, got.hot_y, small.xHotspot, small.yHotspot);
    std::vector<uint8_t> white(pixels.size(), 255);
    for (size_t i = 0; i < white.size(); i++) white[i] = uint8_t(std::min(255, pixels[i] + 255 - pixels[i / 4 * 4 + 3]));
    // The text bar inverts what is under it, which a viewer shows with an edge: black here.
    if (id == 32513) for (size_t i = 0; i < white.size(); i++) white[i] = pixels[i / 4 * 4 + 3] ? 0 : 255;
    BITMAPINFO info{};
    info.bmiHeader = {sizeof(BITMAPINFOHEADER), LONG(got.width), -LONG(got.height), 1, 32, BI_RGB, 0, 0, 0, 0, 0};
    auto dc = GetDC(w);
    RECT whole{0, 0, 1280, 800};
    FillRect(dc, &whole, HBRUSH(GetStockObject(WHITE_BRUSH)));
    SetDIBitsToDevice(dc, 800 - got.hot_x, 300 - got.hot_y, got.width, got.height, 0, 0, 0, got.height, white.data(), &info, DIB_RGB_COLORS);
    ReleaseDC(w, dc);
    wait(seconds * 1000);
  }
  LARGE_INTEGER hz, a, b;
  QueryPerformanceFrequency(&hz);
  std::vector<double> first, took, still;
  for (int i = 0; i < 60; i++) {
    now = LoadCursorW(nullptr, MAKEINTRESOURCEW(all[i % 3].second));
    SetCursor(now), wait(30);
    const int had = sent;
    if (i == 0) cursor.kept.clear();
    for (auto *into : {i < 3 ? &first : &took, &still}) {
      QueryPerformanceCounter(&a);
      cursor.report(nullptr, monitor, false, nullptr);
      QueryPerformanceCounter(&b);
      into->push_back(1000. * double(b.QuadPart - a.QuadPart) / double(hz.QuadPart));
    }
    if (sent != had + 1) printf("FAIL change %d sent %d shapes\n", i, sent - had);
  }
  std::sort(took.begin(), took.end()), std::sort(still.begin(), still.end());
  printf("the first time %.2f, %.2f and %.2f ms; a change of shape: half within %.2f ms, longest %.2f ms; no change: half within %.3f ms, longest %.3f ms\n", first[0],
         first[1], first[2], took[28], took.back(), still[30], still.back());
  // Another arrow from Windows' settings, in the same size, has to replace the one kept.
  wchar_t arrow[MAX_PATH]{};
  DWORD n = sizeof arrow;
  RegGetValueW(HKEY_CURRENT_USER, L"Control Panel\\Cursors", L"Arrow", RRF_RT_REG_SZ | RRF_NOEXPAND, nullptr, arrow, &n);
  auto scheme = [](const wchar_t *file) {
    RegSetKeyValueW(HKEY_CURRENT_USER, L"Control Panel\\Cursors", L"Arrow", REG_EXPAND_SZ, file, DWORD(wcslen(file) + 1) * 2);
    SystemParametersInfoW(SPI_SETCURSORS, 0, nullptr, 0), wait(300);
  };
  auto look = [&](int id) {
    now = LoadCursorW(nullptr, MAKEINTRESOURCEW(id)), SetCursor(now), wait(50);
    cursor.report(nullptr, monitor, false, nullptr);
    return pixels;
  };
  look(32513);
  const auto usual = look(32512);
  scheme(L"%SystemRoot%\\cursors\\aero_up.cur"), look(32513);
  const bool other = look(32512) != usual;
  scheme(arrow), look(32513);
  puts(other && look(32512) == usual ? "Passed: another arrow replaces the kept one" : "FAIL the kept arrow stayed");
  set(before);
}
