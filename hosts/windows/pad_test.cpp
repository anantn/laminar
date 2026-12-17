#define LAMINAR_NOTE_STDERR
// The virtual controller's life on Windows. By default the driver is a stand-in,
// so nothing appears on the computer. Built with -DLIVE it uses the installed
// driver: a real controller appears for a few seconds, and XInput must see its
// buttons, send it rumble and lose it again. It needs the desktop, and takes the
// focus with a small window so that nothing else there reads the controller.
// Never run that while someone uses the computer.
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <windows.h>
#include <atomic>
#include <cfgmgr32.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cwchar>
#include <mutex>
#include <thread>
#include <vector>

using namespace std::chrono_literals;
static void check(bool ok, const char *what) {
  if (!ok) fprintf(stderr, "FAIL %s\n", what), exit(1);
}

#ifndef LIVE
#include <winioctl.h>
static std::mutex lock;
static int opened, closed, created;
static bool missing, asleep;
static uint16_t version = 2, type, event[24]; // the next feedback
static int waiting;
static uint32_t id, buttons, mask = 0x17c;
static std::vector<std::vector<uint8_t>> touches, motions;
static int16_t sticks[4];
static CONFIGRET size(ULONG *n, GUID *, DEVINSTID_W, ULONG) { return *n = missing ? 1 : 4, CR_SUCCESS; }
static CONFIGRET list(GUID *, DEVINSTID_W, wchar_t *b, ULONG, ULONG) { return wcscpy(b, L"x"), CR_SUCCESS; }
static HANDLE file(const wchar_t *, DWORD, DWORD, void *, DWORD, DWORD, HANDLE) {
  std::lock_guard hold(lock);
  return HANDLE(intptr_t(++opened));
}
static BOOL shut(HANDLE) {
  std::lock_guard hold(lock);
  return ++closed, TRUE;
}
static BOOL device(HANDLE, DWORD code, void *in, DWORD size, void *out, DWORD want, DWORD *n, void *) {
  std::lock_guard hold(lock);
  auto word = [&](int at) { uint32_t v; return memcpy(&v, static_cast<char *>(in) + at, 4), v; };
  auto fail = [](DWORD e) { return SetLastError(e), FALSE; };
  *n = want;
  switch ((code >> 2 & 0xfff) - 0x800) {
  case 0: {
    uint16_t info[14] = {28, 0, version, 0, 2, 2, uint16_t(mask)};
    return memcpy(out, info, 28), TRUE;
  }
  case 1:
    if (word(8) < 2) return fail(ERROR_BUSY); // two places are taken
    return type = LOWORD(word(12)), id = word(8), ++created, asleep = false, TRUE;
  case 3:
    if (asleep) return fail(ERROR_DEVICE_REMOVED);
    check(word(8) == id, "the state goes to the pad's own place");
    return buttons = word(12), memcpy(sticks, static_cast<char *>(in) + 16, 8), TRUE;
  case 4:
    if (!waiting) return fail(ERROR_NO_MORE_ITEMS);
    return --waiting, memcpy(out, event, 48), TRUE;
  case 5:
  case 6: {
    auto bytes = static_cast<uint8_t *>(in);
    ((code >> 2 & 0xfff) == 0x805 ? touches : motions).emplace_back(bytes, bytes + size);
    return TRUE;
  }
  }
  return fail(ERROR_INVALID_FUNCTION);
}
#define CM_Get_Device_Interface_List_SizeW size
#define CM_Get_Device_Interface_ListW list
#define CreateFileW file
#define CloseHandle shut
#define DeviceIoControl device
#include "pad.h"

static void feedback(uint16_t kind, std::vector<uint8_t> payload, int times = 1) {
  uint16_t head[8] = {48, 0, 2, 0, uint16_t(id), 0, kind, uint16_t(payload.size())};
  memcpy(event, head, 16), memcpy(event + 8, payload.data(), payload.size()), waiting = times;
}

int main() {
  auto t = pads::Pads::Clock::now();
  Pad on{}, off{};
  on.caps = 15, on.buttons = 1 | 1 << 8 | 1 << 14, on.lx = 32766, on.ly = -32766;
  int pulses = 0, level = -1;
  std::vector<Feel> felt;
  auto send = [&](Feel f) {
    check(!f.index, "slot");
    felt.push_back(f);
    if (f.kind == 1) ++pulses, level = f.data[1];
  };
  auto wait = [&](pads::Pads &p) {
    auto &o = p.slots[0].opening;
    if (o.valid()) o.wait();
  };
  missing = true;
  check(!pads::connect(), "no driver, no controllers");
  missing = false, version = 3;
  check(!pads::connect(), "another protocol, no controllers");
  version = 2;
  check(bool(pads::connect()), "the driver is found");
  check(opened == closed, "asking leaves nothing open");
  {
    pads::Pads pads;
    pads.sample(off, t);
    pads.service(send, t);
    check(!created, "an empty slot makes no controller");
    pads.sample(on, t);
    wait(pads);
    pads.service(send, t);
    check(created == 1 && id == 2, "the first free place is used");
    check(type == 4 && touches.empty() && motions.empty(), "it is an Xbox Series pad");
    check(buttons == (0x1000u | 1 | 0x400), "south, up and guide");
    check(sticks[0] == 32766 && sticks[1] == -32766, "sticks keep up positive");
    pads.sample(off, t + 1s);
    check(!buttons && !sticks[0], "nothing stays held");
    pads.service(send, t + 3s);
    pads.sample(on, t + 3s);
    check(bool(pads.slots[0].device) && buttons, "a short absence keeps the controller");
    pads.sample(off, t + 4s);
    pads.service(send, t + 8s);
    check(!pads.slots[0].device, "a controller that left is removed");
    pads.sample(on, t + 10s);
    wait(pads);
    pads.service(send, t + 10s);
    check(created == 2, "it comes back when plugged in again");
    feedback(4, {0, 0, 0, 0x80, 0, 0, 0, 0});
    pulses = 0;
    for (auto ms = 0ms; ms <= 500ms; ms += 1ms) pads.service(send, t + 11s + ms);
    check(pulses == 3 && level == 0x80, "rumble is repeated while it lasts");
    feedback(4, std::vector<uint8_t>(8));
    for (auto ms = 501ms; ms <= 900ms; ms += 1ms) pads.service(send, t + 11s + ms);
    check(pulses == 4 && !level, "then stops once");
    asleep = true;
    pads.sample(on, t + 12s);
    check(!pads.slots[0].device, "sleep takes the pad away");
    pads.sample(on, t + 12500ms);
    check(!pads.slots[0].opening.valid(), "not again at once");
    pads.sample(on, t + 14s);
    wait(pads);
    pads.service(send, t + 14s);
    check(created == 3 && bool(pads.slots[0].device), "and it returns after waking");
    pads.service(send, t + 25s);
    check(!pads.slots[0].device, "ten seconds without news remove it");
    on.caps = 7;
    pads.sample(on, t + 26s);
    wait(pads);
    pads.service(send, t + 26s);
    pads.sample(off, t + 27s);
    pads.service(send, t + 80s);
    check(bool(pads.slots[0].device), "an older viewer's open menu keeps the controller");
    pads.service(send, t + 88s);
    check(!pads.slots[0].device, "for a minute");

    Pad steam{};
    steam.caps = 15, steam.kind = 3, steam.buttons = 1 << 16 | 1 << 21 | 1 << 23;
    steam.touch[1][0] = 5, steam.touch[1][1] = 6, steam.touch[1][2] = 7;
    steam.accel[1] = 8192, steam.gyro[2] = -16384;
    pads.sample(steam, t + 100s);
    wait(pads);
    pads.service(send, t + 100s);
    check(type == 9 && buttons == (0x40000000u | 0x20000 | 0x8000000), "a Steam Controller with its own buttons");
    check(touches.size() == 1 && touches[0][12] == 1 && touches[0][13] == 1 && touches[0][14] == 5 && touches[0][18] == 7,
          "the right pad is touched");
    int32_t axes[3];
    memcpy(axes, &motions[0][16], 12);
    check(motions.size() == 2 && motions[0][12] == 1 && axes[1] == 9807, "gravity is up");
    memcpy(axes, &motions[1][16], 12);
    check(motions[1][12] == 2 && axes[2] == -1000000, "and it turns at 1000 degrees a second");
    pads.sample(steam, t + 100s);
    check(touches.back()[13] == 3, "a finger that stays moves");
    steam.buttons = 0;
    pads.sample(steam, t + 100s);
    check(touches.back()[13] == 2, "then lifts");
    felt.clear();
    feedback(6, {10, 0, 0, 0, 0x80, 0, 0, 0, 0, 0x40, 0, 0, 0x90, 0, 0, 0}, 3);
    pads.service(send, t + 101s);
    check(felt.size() == 3 && felt[0].kind == 2 && felt[0].length == 10 && felt[0].data[0] == 0x80, "every haptic report is sent");
    int plain = 0;
    deliver(felt[0], [](Feel &) { return 0; }, [&](uint8_t, uint8_t strength, uint8_t) { plain = strength; });
    check(plain == 0x90, "an older viewer gets it as rumble");

    Pad sony{};
    sony.caps = 15, sony.kind = 2, sony.buttons = 1 << 20 | 1 << 22;
    pads.sample(sony, t + 102s);
    check(!pads.slots[0].device, "another controller takes the place");
    pads.sample(sony, t + 104s);
    wait(pads);
    pads.service(send, t + 104s);
    check(type == 6 && buttons == 0x100000, "a DualSense clicks its touchpad");
    felt.clear();
    std::vector<uint8_t> play(32);
    play[1] = 0x20, play[4] = 1, play[5] = 2, play[6] = 3, play[7] = 7, play[8] = 4, play[10] = 6, play[21] = 1;
    feedback(5, play);
    pads.service(send, t + 105s);
    check(felt.size() == 4 && felt[0].kind == 3 && felt[0].data[2] == 3 && felt[1].kind == 4 && felt[1].data[0] == 4 &&
              felt[2].kind == 5 && felt[2].length == 22 && felt[2].data[0] == 6 && felt[2].data[11] == 1 &&
              felt[3].kind == 1 && felt[3].data[0] == 0x20,
          "light, player lights, triggers and rumble come back");
    mask = 0x8;
    pads.sample(steam, t + 106s);
    pads.sample(steam, t + 108s);
    wait(pads);
    pads.service(send, t + 108s);
    check(type == 4 && bool(pads.slots[0].device), "without its type it is an Xbox pad");
    pads.sample(sony, t + 109s);
    pads.sample(sony, t + 111s);
  }
  check(opened == closed, "the end of a session removes everything, also one still opening");
  puts("Passed virtual controller lifetime and rumble");
}
#else
#include <setupapi.h>
#include <hidsdi.h>
#include <xinput.h>
#include "pad.h"
// Open the HID device with these numbers that games would, or nothing.
static HANDLE find(USHORT vendor, USHORT product, USAGE page) {
  GUID guid;
  HidD_GetHidGuid(&guid);
  auto set = SetupDiGetClassDevsW(&guid, nullptr, nullptr, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
  HANDLE found = INVALID_HANDLE_VALUE;
  SP_DEVICE_INTERFACE_DATA item{};
  item.cbSize = sizeof item;
  for (DWORD i = 0; found == INVALID_HANDLE_VALUE && SetupDiEnumDeviceInterfaces(set, nullptr, &guid, i, &item); ++i) {
    alignas(8) BYTE room[2048];
    auto detail = reinterpret_cast<SP_DEVICE_INTERFACE_DETAIL_DATA_W *>(room);
    detail->cbSize = sizeof *detail;
    if (!SetupDiGetDeviceInterfaceDetailW(set, &item, detail, sizeof room, nullptr, nullptr)) continue;
    auto open = [&](DWORD access) {
      return CreateFileW(detail->DevicePath, access, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_EXISTING, FILE_FLAG_OVERLAPPED,
                         nullptr);
    };
    auto h = open(0);
    if (h == INVALID_HANDLE_VALUE) continue;
    HIDD_ATTRIBUTES a{};
    a.Size = sizeof a;
    PHIDP_PREPARSED_DATA parsed = nullptr;
    HIDP_CAPS caps{};
    if (HidD_GetAttributes(h, &a) && a.VendorID == vendor && a.ProductID == product && HidD_GetPreparsedData(h, &parsed)) {
      if (HidP_GetCaps(parsed, &caps) == HIDP_STATUS_SUCCESS && caps.UsagePage == page) found = open(GENERIC_READ | GENERIC_WRITE);
      HidD_FreePreparsedData(parsed);
    }
    CloseHandle(h);
  }
  SetupDiDestroyDeviceInfoList(set);
  return found;
}
// What Windows' own readers see of a PlayStation 5 and a Steam Controller, and
// what they can send back. No trigger, click or movement: Steam could turn
// those into the mouse.
template <class Focused> static void withHid(uint8_t kind, Focused focused) {
  USHORT vendor = kind == 2 ? 0x054c : 0x28de, product = kind == 2 ? 0x0ce6 : 0x1302;
  USAGE page = kind == 2 ? 1 : 0xff00;
  auto real = find(vendor, product, page);
  check(real == INVALID_HANDLE_VALUE, "no real controller of this kind is plugged in");
  Pad p{};
  p.caps = 15, p.kind = kind, p.buttons = 1 | 1 << 23, p.lx = 16512;
  p.touch[1][0] = p.touch[1][1] = 32768, p.touch[1][2] = 1000;
  p.accel[1] = 8192, p.gyro[0] = 4096; // 1 g, 250 degrees a second
  std::vector<Feel> felt;
  std::vector<double> took;
  {
    pads::Pads pads;
    auto run = [&](Pad p, auto time) {
      for (auto end = pads::Pads::Clock::now() + time; pads::Pads::Clock::now() < end; Sleep(4)) {
        check(focused(), "the test keeps the focus");
        auto t = pads::Pads::Clock::now();
        pads.sample(p), pads.service([&](Feel f) { felt.push_back(f); });
        took.push_back(std::chrono::duration<double, std::milli>(pads::Pads::Clock::now() - t).count());
      }
    };
    HANDLE h = INVALID_HANDLE_VALUE;
    for (int i = 0; i < 40 && h == INVALID_HANDLE_VALUE; ++i) run(p, 250ms), h = find(vendor, product, page);
    check(h != INVALID_HANDLE_VALUE, kind == 2 ? "a DualSense appears" : "a Steam Controller appears");
    run(p, 500ms);
    auto event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    auto io = [&](bool write, BYTE *bytes, DWORD n) {
      OVERLAPPED o{};
      o.hEvent = event;
      DWORD done = 0;
      if (!(write ? WriteFile(h, bytes, n, nullptr, &o) : ReadFile(h, bytes, n, nullptr, &o)) && GetLastError() != ERROR_IO_PENDING)
        return DWORD(0);
      for (int i = 0; i < 50 && WaitForSingleObject(event, 0) != WAIT_OBJECT_0; ++i) run(p, 10ms);
      CancelIoEx(h, &o);
      return GetOverlappedResult(h, &o, &done, TRUE) ? done : 0;
    };
    BYTE in[64]{};
    DWORD n = 0;
    for (int i = 0; i < 40; ++i)
      if ((n = io(false, in, sizeof in)) && in[0] == (kind == 2 ? 1 : 0x42)) break;
    printf("report of %lu:", n);
    for (DWORD i = 0; i < n; ++i) printf(" %02x", in[i]);
    puts("");
    auto word = [&](int at) { return int16_t(in[at] | in[at + 1] << 8); };
    if (kind == 2) {
      printf("stick %d, buttons %x %x %x, gyro %d %d %d, accel %d %d %d, finger %d at %d %d\n", in[1], in[8], in[9], in[10], word(16),
             word(18), word(20), word(22), word(24), word(26), !(in[37] & 0x80) || !(in[33] & 0x80), in[38] | (in[39] & 15) << 8,
             in[39] >> 4 | in[40] << 4);
      check(abs(in[1] - 192) < 3 && in[8] == 0x28, "it says what was sent");
      check(!(in[37] & 0x80) || !(in[33] & 0x80), "with the finger");
      BYTE out[48]{2, 4 | 8 | 3, 4};
      out[4] = 128, out[11] = 0x21, out[12] = 0xff, out[45] = 1, out[46] = 2, out[47] = 3;
      check(io(true, out, sizeof out), "a game can write to it");
    } else {
      printf("stick %d, buttons %08lx\n", word(10), *reinterpret_cast<DWORD *>(in + 2));
      check(abs(word(10) - 16512) < 300 && in[2] & 1, "it says what was sent");
      BYTE out[64]{0x80, 0, 0, 0, 0, 0x80, 0, 0, 0x40}; // the two motors
      check(io(true, out, sizeof out), "Steam can write to it");
    }
    run(p, 500ms);
    bool kinds[6]{};
    for (auto &f : felt) {
      if (!kinds[f.kind]) printf("came back: kind %d, %d bytes, first %02x %02x %02x\n", f.kind, f.length, f.data[0], f.data[1], f.data[2]);
      kinds[f.kind] = true;
    }
    check(kind == 2 ? kinds[1] && kinds[3] && kinds[5] : kinds[2], "lights, triggers and motors, or haptics, come back");
    CloseHandle(event);
    CloseHandle(h);
    Pad rest{};
    rest.caps = p.caps, rest.kind = kind;
    run(rest, 200ms);
  }
  auto h = INVALID_HANDLE_VALUE;
  for (int i = 0; i < 40 && (h = find(vendor, product, page)) != INVALID_HANDLE_VALUE; ++i) CloseHandle(h), focused(), Sleep(250);
  check(h == INVALID_HANDLE_VALUE, "it is gone afterwards");
  std::sort(took.begin(), took.end());
  printf("kind %d passed; the session's thread waited %.3f ms (median), %.3f ms (longest of %zu)\n", kind, took[took.size() / 2],
         took.back(), took.size());
}
int main() {
  setvbuf(stdout, nullptr, _IONBF, 0);
  auto dll = LoadLibraryW(L"xinput1_4.dll");
  auto get = reinterpret_cast<DWORD(WINAPI *)(DWORD, XINPUT_STATE *)>(GetProcAddress(dll, "XInputGetState"));
  auto set = reinterpret_cast<DWORD(WINAPI *)(DWORD, XINPUT_VIBRATION *)>(GetProcAddress(dll, "XInputSetState"));
  check(get && set, "XInput");
  auto present = [&] {
    unsigned mask = 0;
    XINPUT_STATE x;
    for (DWORD i = 0; i < 4; ++i) mask |= unsigned(!get(i, &x)) << i;
    return mask;
  };
  auto before = present();
  // Steam can turn a controller into keys, and a focused Laminar viewer passes
  // it on to another computer. So give the keys a window that ignores them.
  auto window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, L"STATIC", L"Laminar controller test", WS_POPUP | WS_VISIBLE,
                                0, 0, 240, 40, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
  SetForegroundWindow(window);
  auto focused = [&] {
    for (MSG m; PeekMessageW(&m, nullptr, 0, 0, PM_REMOVE);) DispatchMessageW(&m);
    return GetForegroundWindow() == window;
  };
  for (int i = 0; i < 20 && !focused(); ++i) Sleep(50);
  check(focused(), "the test's window has the focus (nothing was plugged in)");
  int strongest = 0, last = -1;
  auto send = [&](Feel f) {
    if (f.kind == 1) last = std::max(f.data[0], f.data[1]), strongest = std::max(strongest, last);
  };
  Pad on{};
  on.caps = 7, on.buttons = 1, on.lx = 16512, on.ly = 32767, on.rt = 20; // a light pull, below a click
  unsigned mine = 0;
  std::vector<double> took;
  {
    pads::Pads pads;
    auto run = [&](Pad p, auto time) {
      for (auto end = pads::Pads::Clock::now() + time; pads::Pads::Clock::now() < end; Sleep(4)) {
        check(focused(), "the test keeps the focus");
        auto t = pads::Pads::Clock::now();
        pads.sample(p), pads.service(send);
        took.push_back(std::chrono::duration<double, std::milli>(pads::Pads::Clock::now() - t).count());
      }
    };
    for (int i = 0; i < 20 && !(mine = present() & ~before); ++i) run(on, 250ms);
    check(mine && !(mine & (mine - 1)), "one controller appears");
    DWORD user = 0;
    while (!(mine >> user & 1)) ++user;
    run(on, 500ms);
    XINPUT_STATE x{};
    check(!get(user, &x), "it answers");
    auto &g = x.Gamepad;
    printf("player %lu buttons %x stick %d %d trigger %u\n", user + 1, g.wButtons, g.sThumbLX, g.sThumbLY, g.bRightTrigger);
    check(g.wButtons == XINPUT_GAMEPAD_A && abs(g.sThumbLX - 16512) < 300 && g.sThumbLY > 32000 && g.bRightTrigger == 20,
          "with the state that was sent");
    XINPUT_VIBRATION v{0x8000, 0};
    set(user, &v);
    run(on, 500ms);
    check(abs(strongest - 128) < 4, "rumble comes back");
    v = {};
    set(user, &v);
    run(on, 500ms);
    check(!last, "and stops");
    run(Pad{}, 200ms); // let go of everything first
  }
  for (int i = 0; i < 20 && present() != before; ++i) focused(), Sleep(250);
  check(present() == before, "it is gone afterwards");
  withHid(2, focused);
  withHid(3, focused);
  DestroyWindow(window);
  std::sort(took.begin(), took.end());
  printf("Passed with the real driver. The session's thread waited %.3f ms (median), %.3f ms (longest of %zu)\n",
         took[took.size() / 2], took.back(), took.size());
}
#endif
