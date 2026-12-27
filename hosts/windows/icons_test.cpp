// Desktop icons are put back after a session moves them. Run in the signed-in
// desktop (not over SSH): it moves one real icon two cells and expects it back.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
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
  auto to = match(a, b);
  for (size_t i = 0; i < a.size(); ++i)
    if (*a[i].name && (to[i] == b.size() || apart(a[i].at, b[to[i]].at)))
      return false;
  return true;
}

static void places() {
  Icon a{L"x", {0, 0}}, b{L"x", {100, 0}}, c{L"x", {200, 0}};
  std::vector<Icon> want{a, b};
  using Indices = std::vector<size_t>;
  check(match({b, a}, want) == Indices{1, 0}, "equal names can trade places");
  check(match({c, a}, want) == Indices{1, 0}, "only the one off its place goes back");
  check(match({c, b, a}, want) == Indices{2, 1, 0}, "an added icon stays put");
  check(match({b}, want) == Indices{1}, "a missing icon leaves its place free");
  check(match({a, a}, want) == Indices{0, 1}, "one icon per place");
  check(match({{}, a}, {{}, a}) == Indices{2, 1}, "unnamed icons are ignored");

  check(same(dragged(want, {c, a}, want), {a, c}), "drag one of two equal names");
  check(same(dragged({c, b}, {b, c}, want), want), "a click leaves a previous reflow to repair");
  Icon y{L"y", {0, 100}}, z{L"z", {0, 200}}, x{L"x", {300, 0}}, moved{L"y", {100, 100}};
  want = {a, b, y, z};
  check(same(dragged({c, b, y, z}, {c, b, z, moved}, want), {a, b, moved, z}), "keep the drag and repair the rest");
  check(same(dragged({a, b, y}, {c, x, y}, {a, b, y}), {c, x, y}), "two moves are still a drag");
  check(same(dragged(want, {c, x, moved, z}, want), want), "three of four is Explorer");
  Icon p{L"p", {0, 300}}, q{L"q", {0, 400}};
  want = {a, b, y, z, p, q};
  std::vector<Icon> half{c, x, moved, z, p, q};
  check(same(dragged(want, half, want), half), "exactly half can be a drag");
}

static void date(const std::wstring &file, int seconds) {
  HANDLE f = CreateFileW(file.c_str(), FILE_WRITE_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_DELETE,
                         nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f == INVALID_HANDLE_VALUE)
    return check(false, "open the note to change its time");
  FILETIME t;
  GetSystemTimeAsFileTime(&t);
  auto ticks = (ULONGLONG(t.dwHighDateTime) << 32 | t.dwLowDateTime) + seconds * 10000000LL;
  t = {DWORD(ticks), DWORD(ticks >> 32)};
  check(SetFileTime(f, nullptr, nullptr, &t), "set the note's time");
  CloseHandle(f);
}

int main(int argc, char **argv) {
  places();
  if (argc == 2 && !strcmp(argv[1], "--pure"))
    return failures;
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  wchar_t tmp[MAX_PATH];
  GetTempPathW(MAX_PATH, tmp);
  std::wstring file = std::wstring(tmp) + L"laminar-icons-test.bin";
  auto journal = file + L".journal";
  DeleteFileW(journal.c_str());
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
  auto move = [&] {
    SendMessageW(w, LVM_SETITEMPOSITION, 0, MAKELPARAM(before[0].at.x + 152, before[0].at.y));
  };
  move();
  Sleep(200);
  check(!same(read(), before), "the icon moved");
  keep(file);
  check(same(load(file), before), "a second keep leaves the first note");

  putBack(file);
  Sleep(200);
  check(same(read(), before), "putBack returns every icon to its place");
  check(same(load(file), before), "putBack leaves the note for Explorer's next layout");

  auto worker = watch(journal, file, 1000, 100);
  Sleep(200);
  move();
  if (worker.joinable()) worker.join();
  check(same(read(), before), "settle corrects a later move");
  check(GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES, "settle clears the note at the end");

  keep(file);
  date(file, 60);
  check(!fresh(file), "a note from the future does not count");
  date(file, -240);
  move();
  Sleep(200);
  auto moved = read();
  keep(file);
  check(!same(moved, before) && same(load(file), moved) && fresh(file), "keep replaces a stale note");
  check(save(file, before), "note the original places again");
  date(file, -240);
  putBack(file, false);
  check(same(read(), moved) && !restored.number && GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES,
        "without a journal putBack discards a stale note");
  check(save(file, before), "note the places for a long session");
  date(file, -240);
  putBack(file, true);
  Sleep(200);
  check(same(read(), before) && fresh(file), "with a journal putBack uses and refreshes an old note");
  check(same(restored.before, before), "our own repair is in the last look before a press");

  keep(file);
  putBack(file);
  worker = watch(journal, file, 500, 50);
  Sleep(100);
  check(save(journal, {}), "a session starts during settle");
  if (worker.joinable()) worker.join();
  check(same(load(file), before), "the journal stops settle without clearing the note");
  move();
  keep(file);
  check(same(load(file), before), "settle and the next keep leave the first note");
  DeleteFileW(journal.c_str());
  putBack(file);
  auto old = restored;
  keep(file); // even before the new journal is written
  move();
  settle(journal, file, old, 100, 50);
  check(!same(read(), before) && same(load(file), before), "an old watch stops before the journal appears");

  // Stop the watcher just at its last check, with the note open for deletion.
  HANDLE deleting = CreateFileW(file.c_str(), DELETE, FILE_SHARE_READ | FILE_SHARE_DELETE,
                                nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
  check(deleting != INVALID_HANDLE_VALUE, "the old watcher has the note open");
  if (deleting != INVALID_HANDLE_VALUE) {
    keep(file);
    FILE_DISPOSITION_INFO_EX remove{FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS};
    SetFileInformationByHandle(deleting, FileDispositionInfoEx, &remove, sizeof(remove));
    CloseHandle(deleting);
    check(same(load(file), before), "the old handle cannot delete the note the next session kept");
  }
  putBack(file);
  settle(journal, file, restored, 300, 50);
  check(GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES, "the last settle clears the note");

  putBack(file); // nothing to do, and no harm
  check(same(read(), before), "putBack without a note changes nothing");

  printf("%s\n", failures ? "FAILED" : "PASSED");
  return failures;
}
