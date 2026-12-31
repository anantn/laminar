// vault.h: two programs change the list of paired devices at the same time. What either
// reports as saved is on file afterwards, also when the lock can't be taken.
//   x86_64-w64-mingw32-g++ -std=c++20 -static -Icore/live/include hosts/windows/vault_test.cpp -lcrypt32 -o vault-test.exe
// Run it in an empty folder: it writes its own list there.
#include "vault.h"
#include <cstdio>
#include <functional>
extern "C" void live_note(const char *text) { printf("note: %s\n", text); }

static const char *file = "phone.dpapi", *lockFile = "phone.dpapi.lock";
static std::string list() {
  Settings s{};
  vault(s, file, false);
  return std::string((const char *)s.saved, s.length);
}
// As every change in main.cpp. `meanwhile` runs between reading and writing.
static bool add(char device, const std::function<void()> &meanwhile = [] {}) try {
  std::lock_guard one(listOnFile);
  Settings s{};
  vault(s, file, false);
  meanwhile();
  s.saved[s.length++] = device;
  vault(s, file, true);
  return true;
} catch (const std::exception &e) {
  printf("%c refused: %s\n", device, e.what());
  return false;
}
static bool together(const char *self) {
  DeleteFileA(file);
  if (!add('a') && GetFileAttributesA(lockFile) == INVALID_FILE_ATTRIBUTES) return false;
  PROCESS_INFORMATION other{};
  auto another = [&] {
    STARTUPINFOA start{};
    start.cb = sizeof start;
    std::string line = "\"" + std::string(self) + "\" c";
    if (CreateProcessA(nullptr, line.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr, &start, &other))
      WaitForSingleObject(other.hProcess, 1500); // it waits for the lock, or is through
  };
  const bool one = add('b', another);
  if (!other.hProcess) another(); // the first was refused before it read the list
  DWORD two = 0;
  if (other.hProcess) {
    WaitForSingleObject(other.hProcess, INFINITE);
    GetExitCodeProcess(other.hProcess, &two);
  }
  std::string now = list();
  printf("b %s, c %s, on file: \"%s\"\n", one ? "saved" : "refused", two ? "saved" : "refused", now.c_str());
  return one == (now.find('b') != now.npos) && bool(two) == (now.find('c') != now.npos);
}
int main(int argc, char **argv) {
  if (argc > 1) return add(*argv[1]);
  setvbuf(stdout, nullptr, _IONBF, 0);
  int bad = 0;
  auto is = [&](bool ok, const char *what) { printf("%s %s\n", ok ? "PASS" : "FAIL", what), bad += !ok; };
  is(together(argv[0]) && list() == "abc", "with the lock both are saved");
  DeleteFileA(lockFile);
  CreateDirectoryA(lockFile, nullptr);
  is(together(argv[0]), "without it nothing seems saved and is lost");
  RemoveDirectoryA(lockFile);
  is(add('d'), "and it goes on once the lock is back");
  return bad;
}
