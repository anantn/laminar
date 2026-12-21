// The Windows host's default microphone (hosts/windows/mic.h), without a session:
// default-input          the three defaults, and whether the cable is there
// default-input switch   the cable for a second or two, and back. Opens no microphone.
#include <stdexcept>
#include <algorithm>
#include <cstdio>
#include <memory>
#include <windows.h>
#include <wrl/client.h>
using Microsoft::WRL::ComPtr;
#include <mmdeviceapi.h>
#include <audioclient.h>
#include "Live.h"
#include "../../hosts/windows/mic.h"
static void show(const char *when) {
  printf("%s:\n", when);
  for (auto &id : DefaultInput::now()) printf("  %ls\n", id.c_str());
}
int main(int argc, char **) {
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  auto ours = DefaultInput::id(Cable::find(eCapture).Get());
  printf("cable: %ls\n", ours.empty() ? L"none" : ours.c_str());
  auto before = DefaultInput::now();
  show("before");
  // Not while a program records: it might follow the change.
  bool busy = false;
  for (auto &id : {before[0], before[2], ours}) {
    ComPtr<IMMDevice> device;
    ComPtr<IAudioSessionManager2> manager;
    bool used = false;
    HRESULT hr = DefaultInput::devices()->GetDevice(id.c_str(), &device);
    if (SUCCEEDED(hr)) hr = device->Activate(__uuidof(IAudioSessionManager2), CLSCTX_INPROC_SERVER, nullptr, (void **)manager.GetAddressOf());
    bool known = SUCCEEDED(hr) && Listeners::running(manager.Get(), used);
    printf("%ls: %s %08lx\n", id.c_str(), !known ? "unknown" : used ? "recording" : "free", (unsigned long)hr);
    busy |= !known || used;
  }
  if (argc < 2 || ours.empty()) return 0;
  if (busy) return puts("a program may be recording: nothing changed"), 2;
  bool good = true;
  {
    DefaultInput input;
    input.follow(true);
    Sleep(1000);
    show("switched on");
    good &= DefaultInput::now() == DefaultInput::Roles{ours, ours, ours};
    input.follow(false);
    Sleep(1000);
    show("switched off");
    good &= DefaultInput::now() == before;
    for (int i = 0; i < 40; i++) input.follow(i % 2 == 0); // without a pause
    input.work = {};
    show("on and off quickly, ends off");
    good &= DefaultInput::now() == before;
    input.follow(true);
  }
  show("the session is over");
  good &= DefaultInput::now() == before;
  {
    DefaultInput input;
    input.follow(true);
    input.work = {};
    input.on = false; // as if killed
  }
  good &= DefaultInput::now() == DefaultInput::Roles{ours, ours, ours};
  DefaultInput::putBack();
  show("killed, and the next start");
  good &= DefaultInput::now() == before && GetFileAttributesW(DefaultInput::file().c_str()) == INVALID_FILE_ATTRIBUTES;
  puts(good ? "PASS" : "FAIL");
  return !good;
}
