// The list of paired devices on file, for this Windows account only (DPAPI).
#pragma once
#include "Live.h"
#include "note.h"
#include <windows.h>
#include <wincrypt.h>
#include <atomic>
#include <cstring>
#include <fstream>
#include <iterator>
#include <mutex>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

static void vaultOnce(Settings &s, const char *name, bool save) {
  DATA_BLOB a = {}, b = {};
  if (save) {
    a = {DWORD(s.length), s.saved};
    if (!CryptProtectData(&a, nullptr, nullptr, nullptr, nullptr, CRYPTPROTECT_UI_FORBIDDEN, &b))
      throw std::runtime_error("DPAPI save");
    std::string pending = std::string(name) + ".new";
    std::ofstream out(pending, std::ios::binary);
    out.write((char *)b.pbData, b.cbData);
    out.close();
    LocalFree(b.pbData);
    if (!out || !MoveFileExA(pending.c_str(), name, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH))
      throw std::runtime_error("vault write");
  } else {
    std::ifstream in(name, std::ios::binary);
    if (!in) {
      if (GetFileAttributesA(name) == INVALID_FILE_ATTRIBUTES && GetLastError() == ERROR_FILE_NOT_FOUND) return;
      throw std::runtime_error("Can't read the paired devices"); // another program may hold the file for a moment
    }
    std::vector<uint8_t> data((std::istreambuf_iterator<char>(in)), {});
    a = {DWORD(data.size()), data.data()};
    if (!CryptUnprotectData(&a, nullptr, nullptr, nullptr, nullptr, CRYPTPROTECT_UI_FORBIDDEN,
                            &b) ||
        b.cbData > sizeof(s.saved))
      throw std::runtime_error("Invalid vault");
    memcpy(s.saved, b.pbData, s.length = b.cbData);
    LocalFree(b.pbData);
  }
}
// Another program, such as a virus scanner, may hold the file for a moment. A list that
// can't be read is never written over: whoever wanted to change it hears of it.
static void vault(Settings &s, const char *name, bool save) {
  static std::atomic<bool> told = false;
  for (int left = 5;; Sleep(100)) try {
      vaultOnce(s, name, save);
      told = false;
      return;
    } catch (const std::exception &e) {
      if (--left) continue;
      if (!told.exchange(true)) note("The list of paired devices stays as it is: %s\n", e.what());
      throw;
    }
}
// Held from reading the list to writing it. Several threads change it, and
// --remove-viewer is a process of its own, which the lock on the second file keeps out.
// It throws if it can't be had: a change made without it could undo one that another
// program has just saved, or be undone, and yet both would seem done.
struct ListOnFile {
  std::mutex threads;
  HANDLE file = INVALID_HANDLE_VALUE;
  void lock() {
    threads.lock();
    static bool told = false;
    for (int left = 5;; Sleep(100)) { // as in vault: another program may hold the file for a moment
      file = CreateFileA("phone.dpapi.lock", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
      OVERLAPPED start = {};
      if (file != INVALID_HANDLE_VALUE && LockFileEx(file, LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &start)) {
        told = false;
        return;
      }
      auto why = GetLastError();
      if (--left) {
        close();
        continue;
      }
      // The thread that watches comes here every second.
      if (!std::exchange(told, true)) note("The list of paired devices has no lock, so it stays as it is: %lu\n", why);
      unlock();
      throw std::runtime_error("The list of paired devices has no lock");
    }
  }
  void unlock() {
    close();
    threads.unlock();
  }
private:
  void close() {
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    file = INVALID_HANDLE_VALUE;
  }
};
static ListOnFile &listOnFile = *new ListOnFile; // never destroyed: a slow save can outlast main
