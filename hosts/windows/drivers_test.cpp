// drivers.h's reading of a device's access list. Run on Windows; it installs nothing.
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include <windows.h>
#include <cstdio>
#include <string>
#include "drivers.h"

int main() {
  int bad = 0;
  auto is = [&](bool want, const wchar_t *list) {
    if (drivers::letsIn(list) != want) bad++, printf("wrong: %ls\n", list);
  };
  is(false, L"D:P(A;;GA;;;SY)(A;;GA;;;S-1-5-80-2333729190-1599198784-3320592948-2337414441-3098439965)");
  is(true, L"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)(A;;GA;;;UD)");
  is(true, L"D:P(A;;GA;;;IU)");
  is(true, L"D:P(A;;FA;;;IU)");
  is(true, L"D:P(A;;FRFW;;;IU)");
  is(true, L"D:P(A;;GA;;;SY)(A;;GWGR;;;WD)"); // everyone
  is(false, L"D:P(A;;GR;;;IU)");  // reads only
  is(false, L"D:P(D;;GRGW;;;IU)"); // refused
  is(false, L"D:P(A;;GRGW;;;BA)");
  is(false, L"nonsense");
  {
    // A package counts as absent only when every file that may be it could be read.
    namespace fs = std::filesystem;
    auto folder = fs::temp_directory_path() / ("laminar-inf-" + std::to_string(GetCurrentProcessId()));
    fs::create_directories(folder);
    auto put = [&](const char *name, const char *text) { std::ofstream(folder / name, std::ios::binary) << text; };
    auto look = [&](const wchar_t *want, bool wantSure, const char *what) {
      bool sure = true;
      auto name = drivers::package((folder / "ours.inf").wstring(), folder.wstring() + L"\\", sure);
      if (name != want || sure != wantSure) bad++, printf("wrong: %s: %ls %d\n", what, name.c_str(), sure);
    };
    put("ours.inf", "driver A");
    look(L"", true, "no package at all");
    put("oem1.inf", "driver B"), put("oem2.inf", "longer than ours");
    look(L"", true, "only others");
    HANDLE held = CreateFileW((folder / "oem1.inf").c_str(), GENERIC_READ, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    look(L"", false, "one that can't be read");
    CloseHandle(held);
    put("oem3.inf", "driver A");
    look(L"oem3.inf", true, "there");
    fs::remove(folder / "ours.inf");
    look(L"", false, "our own is gone");
    fs::remove_all(folder);
  }
  printf("drivers there: %d\n", drivers::there());
  puts(bad ? "FAILED" : "ok");
  return bad;
}
