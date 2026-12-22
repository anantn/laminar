// Desktop icons are put back after a session moves them. Run in the signed-in
// desktop (not over SSH): it moves one real icon two cells and expects it back.
#define LAMINAR_NOTE_STDERR
#include "icons.h"
#include <cstdio>
#include <cstdlib>

using namespace desktop_icons;

static int failures = 0;
static void check(bool ok, const char *what) {
  printf("%s %s\n", ok ? "ok  " : "FAIL", what);
  failures += !ok;
}
static bool same(const std::vector<Icon> &a, const std::vector<Icon> &b) {
  if (a.size() != b.size())
    return false;
  for (auto &x : a) {
    bool found = false;
    for (auto &y : b)
      if (!wcscmp(x.name, y.name))
        found = abs(x.at.x - y.at.x) <= 30 && abs(x.at.y - y.at.y) <= 40;
    if (!found)
      return false;
  }
  return true;
}

int main() {
  wchar_t tmp[MAX_PATH];
  GetTempPathW(MAX_PATH, tmp);
  std::wstring file = std::wstring(tmp) + L"laminar-icons-test.bin";
  DeleteFileW(file.c_str());

  auto before = read();
  check(!before.empty(), "the desktop's icons can be read");
  if (before.empty())
    return 1;

  check(save(file, before) && same(load(file), before), "a note reads back as written");
  DeleteFileW(file.c_str());

  keep(file);
  check(GetFileAttributesW(file.c_str()) != INVALID_FILE_ATTRIBUTES, "keep notes the places");

  // Move the first icon two cells right, as a reflow would, and note again:
  // the first note must win.
  HWND w = view();
  SendMessageW(w, LVM_SETITEMPOSITION, 0, MAKELPARAM(before[0].at.x + 152, before[0].at.y));
  Sleep(200);
  check(!same(read(), before), "the icon moved");
  keep(file);
  check(same(load(file), before), "a second keep leaves the first note");

  putBack(file);
  Sleep(200);
  check(same(read(), before), "putBack returns every icon to its place");
  check(GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES, "putBack clears the note");

  putBack(file); // nothing to do, and no harm
  check(same(read(), before), "putBack without a note changes nothing");

  printf("%s\n", failures ? "FAILED" : "PASSED");
  return failures;
}
