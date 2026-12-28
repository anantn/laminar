#pragma once
// Explorer can lay out the icons again seconds after the monitors come back.
// Keep their original places beside the display journal through that last
// reflow, even across a crash or several sessions close together.
#include <windows.h>
#include <commctrl.h>
#include <cstdio>
#include <cstring>
#include <functional>
#include "note.h"
#include <string>
#include <thread>
#include <utility>
#include <vector>

// Tried after a host crash mid-session: all 13 icons were off their places and went back.
namespace desktop_icons {

struct Icon {
  wchar_t name[260];
  POINT at;
};

inline HWND view() {
  HWND defView = FindWindowExW(FindWindowW(L"Progman", nullptr), nullptr, L"SHELLDLL_DefView", nullptr);
  for (HWND w = nullptr; !defView;) {
    w = FindWindowExW(nullptr, w, L"WorkerW", nullptr);
    if (!w)
      return nullptr;
    defView = FindWindowExW(w, nullptr, L"SHELLDLL_DefView", nullptr);
  }
  return FindWindowExW(defView, nullptr, L"SysListView32", nullptr);
}

// The list view lives in Explorer, so names and places pass through its memory.
struct Shared {
  HANDLE process = nullptr;
  BYTE *at = nullptr;
  explicit Shared(HWND w) {
    DWORD pid = 0;
    GetWindowThreadProcessId(w, &pid);
    process = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE, FALSE, pid);
    if (process)
      at = static_cast<BYTE *>(VirtualAllocEx(process, nullptr, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
  }
  ~Shared() {
    if (at)
      VirtualFreeEx(process, at, 0, MEM_RELEASE);
    if (process)
      CloseHandle(process);
  }
  bool ok() const { return at; }
};

// Every icon's name and place, in Explorer's order, or nothing if its desktop isn't
// there. One that can't be read has no name, so that the others keep their numbers.
inline std::vector<Icon> read() {
  std::vector<Icon> icons;
  HWND w = view();
  if (!w)
    return icons;
  Shared mem(w);
  if (!mem.ok())
    return icons;
  int count = int(SendMessageW(w, LVM_GETITEMCOUNT, 0, 0));
  for (int i = 0; i < count && i < 1024; ++i) {
    LVITEMW item{};
    item.mask = LVIF_TEXT;
    item.iItem = i;
    item.pszText = reinterpret_cast<LPWSTR>(mem.at + 1024);
    item.cchTextMax = 260;
    Icon icon{};
    SIZE_T n = 0;
    if (!WriteProcessMemory(mem.process, mem.at, &item, sizeof(item), &n) ||
        !SendMessageW(w, LVM_GETITEMTEXTW, i, LPARAM(mem.at)) ||
        !ReadProcessMemory(mem.process, mem.at + 1024, icon.name, sizeof(icon.name), &n) ||
        !SendMessageW(w, LVM_GETITEMPOSITION, i, LPARAM(mem.at)) ||
        !ReadProcessMemory(mem.process, mem.at, &icon.at, sizeof(icon.at), &n)) {
      icons.push_back({});
      continue;
    }
    icon.name[259] = 0;
    icons.push_back(icon);
  }
  return icons;
}

inline bool full(HWND w) {
  RECT r{};
  return w && GetClientRect(GetParent(w), &r) && r.right == GetSystemMetrics(SM_CXVIRTUALSCREEN) &&
         r.bottom == GetSystemMetrics(SM_CYVIRTUALSCREEN);
}

// With "Auto arrange icons" Explorer alone decides where they stand.
inline bool arranged(HWND w) { return w && GetWindowLongW(w, GWL_STYLE) & LVS_AUTOARRANGE; }

inline int buttons() {
  int state = GetAsyncKeyState(VK_LBUTTON) | GetAsyncKeyState(VK_RBUTTON);
  wchar_t name[32]{};
  if (GetClassNameW(GetForegroundWindow(), name, 32) &&
      (!wcscmp(name, L"Progman") || !wcscmp(name, L"WorkerW")))
    return state & 0x8001;
  return 0;
}

inline bool apart(POINT a, POINT b) {
  return abs(a.x - b.x) > 30 || abs(a.y - b.y) > 40;
}

// Reserve occupied places first. Two icons can have the same name.
inline std::vector<size_t> match(const std::vector<Icon> &now, const std::vector<Icon> &want) {
  std::vector<size_t> to(now.size(), want.size());
  std::vector<bool> taken(want.size());
  for (int pass = 0; pass < 2; ++pass)
    for (size_t i = 0; i < now.size(); ++i) {
      if (!*now[i].name || to[i] != want.size())
        continue;
      for (size_t j = 0; j < want.size(); ++j)
        if (!taken[j] && !wcscmp(now[i].name, want[j].name) && (pass || !apart(now[i].at, want[j].at))) {
          to[i] = j;
          taken[j] = true;
          break;
        }
    }
  return to;
}

inline std::vector<Icon> dragged(const std::vector<Icon> &before, const std::vector<Icon> &after,
                                 const std::vector<Icon> &want) {
  auto was = match(after, before);
  auto to = match(before, want);
  auto next = want;
  size_t seen = 0, moved = 0;
  for (size_t i = 0; i < after.size(); ++i) {
    auto j = was[i];
    if (j == before.size())
      continue;
    ++seen;
    if (apart(before[j].at, after[i].at)) {
      ++moved;
      if (to[j] != want.size())
        next[to[j]].at = after[i].at;
    }
  }
  if (moved >= 3 && moved * 2 > seen)
    return want; // Explorer laid them out again during the press.
  return next;
}

template <class F> unsigned place(HWND w, std::vector<Icon> &now, const std::vector<Icon> &want, F go) {
  unsigned moved = 0;
  auto to = match(now, want);
  for (size_t i = 0; i < now.size(); ++i) {
    if (to[i] == want.size() || !apart(now[i].at, want[to[i]].at))
      continue;
    if (!full(w) || !go())
      break;
    auto at = want[to[i]].at;
    if (SendMessageW(w, LVM_SETITEMPOSITION, i, MAKELPARAM(at.x, at.y))) {
      now[i].at = at; // Don't count our own move as a drag.
      ++moved;
    }
  }
  return moved;
}

inline std::wstring location() {
  wchar_t dir[MAX_PATH];
  DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", dir, MAX_PATH);
  return n && n < MAX_PATH ? std::wstring(dir) + L"\\Laminar\\icons.bin" : L"";
}

inline bool save(const std::wstring &file, const std::vector<Icon> &icons, bool inUse = false) {
  std::wstring tmp = file + L".tmp";
  HANDLE f = CreateFileW(tmp.c_str(), GENERIC_WRITE | DELETE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f == INVALID_HANDLE_VALUE)
    return false;
  DWORD n = 0, bytes = DWORD(icons.size() * sizeof(Icon));
  bool ok = (!bytes || WriteFile(f, icons.data(), bytes, &n, nullptr)) && n == bytes && FlushFileBuffers(f);
  if (ok && inUse) {
    // Replace even an open file. Its old handle still refers to the old note.
    std::vector<BYTE> buf(sizeof(FILE_RENAME_INFO) + file.size() * sizeof(wchar_t));
    auto name = reinterpret_cast<FILE_RENAME_INFO *>(buf.data());
    name->Flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
    name->FileNameLength = DWORD(file.size() * sizeof(wchar_t));
    memcpy(name->FileName, file.data(), name->FileNameLength);
    ok = SetFileInformationByHandle(f, FileRenameInfoEx, name, DWORD(buf.size()));
  }
  CloseHandle(f);
  return ok && (inUse || MoveFileExW(tmp.c_str(), file.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH));
}

inline std::vector<Icon> load(const std::wstring &file) {
  std::vector<Icon> icons;
  HANDLE f = CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE,
                         nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f == INVALID_HANDLE_VALUE)
    return icons;
  DWORD size = GetFileSize(f, nullptr), n = 0;
  if (size != INVALID_FILE_SIZE && size % sizeof(Icon) == 0 && size <= 1024 * sizeof(Icon)) {
    icons.resize(size / sizeof(Icon));
    if (size && (!ReadFile(f, icons.data(), size, &n, nullptr) || n != size))
      icons.clear();
  }
  CloseHandle(f);
  for (auto &icon : icons)
    icon.name[259] = 0;
  return icons;
}

// A watcher may sleep through a whole session in another host. Give each
// restore its number under the display lock, before starting the thread.
struct Restore {
  LONG number = 0;
  std::vector<Icon> before;
  bool pressed = false;
  std::function<bool()> windows;

  int press() {
    auto state = buttons();
    if (state)
      pressed = true; // The low bit alone means a whole press between looks.
    return state;
  }
};
inline thread_local Restore restored;

inline LONG *turn() {
  // Keep the name and view alive until the last detached thread exits.
  static HANDLE h = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0,
                                       sizeof(LONG), L"Local\\LaminarIconTurn");
  static auto p = h ? static_cast<LONG *>(MapViewOfFile(h, FILE_MAP_WRITE, 0, 0, sizeof(LONG))) : nullptr;
  return p;
}

// A new turn must not begin between the watcher's check and its rename.
struct NoteLock {
  HANDLE mutex = CreateMutexW(nullptr, FALSE, L"Local\\LaminarIconNote");
  DWORD result = WaitForSingleObject(mutex, INFINITE);
  bool held() const { return result == WAIT_OBJECT_0 || result == WAIT_ABANDONED; }
  ~NoteLock() {
    if (held()) ReleaseMutex(mutex);
    if (mutex) CloseHandle(mutex);
  }
};

inline LONG nextTurn() {
  NoteLock lock;
  return lock.held() && turn() ? InterlockedIncrement(turn()) : 0;
}

inline bool fresh(const std::wstring &file) {
  WIN32_FILE_ATTRIBUTE_DATA data;
  if (!GetFileAttributesExW(file.c_str(), GetFileExInfoStandard, &data))
    return false;
  FILETIME now;
  GetSystemTimeAsFileTime(&now);
  auto ticks = [](FILETIME t) { return (ULONGLONG(t.dwHighDateTime) << 32) | t.dwLowDateTime; };
  auto written = ticks(data.ftLastWriteTime);
  return written <= ticks(now) + 5 * 10000000ULL && written + 180 * 10000000ULL > ticks(now);
}

inline void touch(const std::wstring &file) {
  HANDLE f = CreateFileW(file.c_str(), FILE_WRITE_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f != INVALID_HANDLE_VALUE) {
    FILETIME now;
    GetSystemTimeAsFileTime(&now);
    SetFileTime(f, nullptr, nullptr, &now);
    CloseHandle(f);
  }
}

inline void discard(const std::wstring &file) {
  HANDLE f = CreateFileW(file.c_str(), DELETE, FILE_SHARE_READ | FILE_SHARE_DELETE,
                         nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f != INVALID_HANDLE_VALUE) {
    FILE_DISPOSITION_INFO_EX remove{FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS};
    SetFileInformationByHandle(f, FileDispositionInfoEx, &remove, sizeof(remove));
    CloseHandle(f);
  }
}

inline void keep(const std::wstring &file = location()) {
  nextTurn(); // stop the watcher before we rely on the note
  if (file.empty())
    return;
  std::vector<Icon> icons;
  bool inUse = false;
  if (fresh(file)) {
    // If a watcher already has DELETE, keep a copy its handle can't delete.
    HANDLE f = CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (f != INVALID_HANDLE_VALUE) {
      CloseHandle(f);
      return;
    }
    DWORD error = GetLastError();
    inUse = error == ERROR_SHARING_VIOLATION;
    if (inUse)
      icons = load(file);
    else if (error != ERROR_FILE_NOT_FOUND && error != ERROR_PATH_NOT_FOUND)
      return;
  } else {
    discard(file);
  }
  if (icons.empty())
    icons = read();
  if (!icons.empty() && !save(file, icons, inUse))
    note("Icons: could not note their places\n");
}

inline LONG putBack(const std::wstring &file = location(), bool journal = false) {
  restored = {};
  auto number = nextTurn();
  if (file.empty() || GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES)
    return number;
  if ((!journal && !fresh(file)) || arranged(view())) {
    discard(file);
    return number;
  }
  restored.number = number;
  touch(file);
  auto want = load(file);
  unsigned moved = 0;
  if (!want.empty()) {
    for (int i = 0; i < 20 && (!full(view()) || (buttons() & 0x8000)); ++i)
      Sleep(100);
    Sleep(300);
    // Leave a longer hold to the watcher so it doesn't tie up the displays.
    if (!(buttons() & 0x8000)) {
      HWND w = view();
      restored.before = read();
      moved = place(w, restored.before, want, [] { return !restored.press(); });
    }
  }
  note("Icons: %u of %zu put back\n", moved, want.size());
  return number;
}

inline bool ours(const std::wstring &journal, LONG number) {
  return number && GetFileAttributesW(journal.c_str()) == INVALID_FILE_ATTRIBUTES &&
         GetLastError() == ERROR_FILE_NOT_FOUND && InterlockedCompareExchange(turn(), 0, 0) == number;
}

inline void settle(std::wstring journal, std::wstring file, Restore start,
                   DWORD duration = 15000, DWORD interval = 250) {
  auto began = GetTickCount64();
  auto ours = [&] {
    if (GetTickCount64() - began >= 8ull * duration)
      return false; // Leave the note to age.
    return desktop_icons::ours(journal, start.number);
  };
  auto want = ours() ? load(file) : std::vector<Icon>{};
  unsigned moved = 0, rounds = 0;
  ULONGLONG last = 0, touched = began;
  bool changed = false;
  // After many changes it took Explorer 19 s to fill the monitors again (a PC with three monitors, 26 Dec 2026).
  ULONGLONG since = 0;
  for (; ours(); Sleep(interval)) {
    if (start.windows && !start.windows())
      start.windows = {};
    if (GetTickCount64() - touched >= 1000) {
      NoteLock lock;
      if (!lock.held() || !ours())
        break;
      touch(file);
      touched = GetTickCount64();
    }
    HWND w = view();
    if (!w || (start.press() & 0x8000)) {
      since = 0;
      continue;
    }
    auto icons = read();
    if (start.press() || w != view()) {
      since = 0; // A press during the read needs another look.
      continue;
    }
    if (start.pressed) {
      since = 0;
      auto next = dragged(start.before, icons, want);
      if (!want.empty() && memcmp(next.data(), want.data(), want.size() * sizeof(Icon))) {
        want = std::move(next);
        changed = true;
      }
      start.pressed = false;
    }
    if (changed) {
      NoteLock lock;
      if (!lock.held() || !ours())
        break;
      changed = !save(file, want, true);
    }
    start.before = std::move(icons);
    auto n = place(w, start.before, want, [&] { return ours() && !arranged(w) && !start.press(); });
    auto now = GetTickCount64();
    if (n)
      moved += n, last = now - began, ++rounds;
    // Something else holds them where they are: no moving back and forth.
    const bool lost = rounds > 8 || arranged(w);
    if (!lost && (n || start.pressed || !full(w)))
      since = 0;
    else if (!lost && !since)
      since = now;
    else if (lost || now - since >= duration) {
      NoteLock lock;
      if (!lock.held() || !ours())
        break;
      if (lost || !start.press()) {
        discard(file);
        break;
      }
      since = 0;
    }
  }
  if (moved)
    note("Icons: %u put back again, last after %llu ms\n", moved, last);
  // There may be windows left even when there were no icons to put back.
  while (start.windows && start.windows())
    Sleep(interval);
}

inline std::thread watch(const std::wstring &journal, const std::wstring &file = location(),
                         DWORD duration = 15000, DWORD interval = 250) {
  if (!restored.number && !restored.windows)
    return {};
  return std::thread(settle, journal, file, std::exchange(restored, {}), duration, interval);
}

} // namespace desktop_icons
