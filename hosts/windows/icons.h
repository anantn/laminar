#pragma once
// Desktop icons stay where they were. Explorer reflows icons whenever the screen
// they sit on goes away or shrinks, and keeps that reflow when the monitors come
// back in some orders, so a session could leave them on another monitor. The
// host notes every icon's place before the first display change and puts back
// any that moved once the monitors are restored, including after a crash: the
// note lives in a file next to the display journal until it has been applied.
#include <windows.h>
#include <commctrl.h>
#include <cstdio>
#include "note.h"
#include <string>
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

// Puts each named icon at its noted place if it is more than half a cell away.
// Returns how many moved.
inline unsigned place(const std::vector<Icon> &want) {
  HWND w = view();
  if (!w)
    return 0;
  unsigned moved = 0;
  auto now = read();
  for (size_t i = 0; i < now.size(); ++i)
    for (auto &icon : want)
      if (*icon.name && !wcscmp(icon.name, now[i].name)) {
        if (abs(icon.at.x - now[i].at.x) > 30 || abs(icon.at.y - now[i].at.y) > 40) {
          SendMessageW(w, LVM_SETITEMPOSITION, i, MAKELPARAM(icon.at.x, icon.at.y));
          ++moved;
        }
        break;
      }
  return moved;
}

inline std::wstring location() {
  wchar_t dir[MAX_PATH];
  DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", dir, MAX_PATH);
  return n && n < MAX_PATH ? std::wstring(dir) + L"\\Laminar\\icons.bin" : L"";
}

inline bool save(const std::wstring &file, const std::vector<Icon> &icons) {
  std::wstring tmp = file + L".tmp";
  HANDLE f = CreateFileW(tmp.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
  if (f == INVALID_HANDLE_VALUE)
    return false;
  DWORD n = 0, bytes = DWORD(icons.size() * sizeof(Icon));
  bool ok = (!bytes || WriteFile(f, icons.data(), bytes, &n, nullptr)) && n == bytes && FlushFileBuffers(f);
  CloseHandle(f);
  return ok && MoveFileExW(tmp.c_str(), file.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
}

inline std::vector<Icon> load(const std::wstring &file) {
  std::vector<Icon> icons;
  HANDLE f = CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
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

// Before the first display change of a session. A note left by a session that
// never finished is the older, truer one, so it is kept.
inline void keep(const std::wstring &file = location()) {
  if (file.empty() || GetFileAttributesW(file.c_str()) != INVALID_FILE_ATTRIBUTES)
    return;
  auto icons = read();
  if (!icons.empty() && !save(file, icons))
    note("Icons: could not note their places\n");
}

// After the monitors are back. Explorer lays the desktop out again on its own
// after a display change, so this waits for it to settle and then corrects.
inline void putBack(const std::wstring &file = location()) {
  if (file.empty() || GetFileAttributesW(file.c_str()) == INVALID_FILE_ATTRIBUTES)
    return;
  auto want = load(file);
  unsigned moved = 0;
  if (!want.empty()) {
    for (int i = 0; i < 20; ++i) {
      HWND w = view();
      RECT r{};
      if (w && GetClientRect(GetParent(w), &r) && r.right == GetSystemMetrics(SM_CXVIRTUALSCREEN) &&
          r.bottom == GetSystemMetrics(SM_CYVIRTUALSCREEN))
        break;
      Sleep(100);
    }
    Sleep(300);
    moved = place(want);
  }
  note("Icons: %u of %zu put back\n", moved, want.size());
  DeleteFileW(file.c_str());
}

} // namespace desktop_icons
