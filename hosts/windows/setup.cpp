// Laminar Setup.exe: the only Laminar program that asks Windows for an
// administrator. Unsigned programs are named in that question by their file,
// so this one name stands for every step that needs one: the firewall and
// drivers, the microphone, removing them, and letting a device in when locked.
//
// It starts one of two programs beside it, already elevated, with one of a
// fixed list of words, and passes back its exit code. Its own failures are
// negative, so that the app never reads them as the program's answer (bits).
// Nothing names another program or a path. The program is held open, so that
// it can't be written, renamed or deleted, from before it starts until it ends.
//
// Both programs must match the ones built with Setup. The publisher alone
// can't tell us that. Both link with the System32-only flag for imports, and have
// their manifest inside. This is about the two programs only: Windows itself checks
// the signatures of the drivers that laminar-host.exe installs from this folder.
#include <windows.h>
#include <bcrypt.h>
#include <string>
#include <vector>

namespace {

bool digits(const wchar_t *s) {
  size_t n = 0;
  for (; s[n]; ++n)
    if (s[n] < L'0' || s[n] > L'9') return false;
  return n >= 1 && n <= 10;
}

// Which program, for which words; null when they aren't allowed.
const wchar_t *program(const std::vector<std::wstring> &w) {
  auto is = [&](std::initializer_list<const wchar_t *> want) {
    if (w.size() != want.size()) return false;
    size_t i = 0;
    for (auto x : want)
      if (w[i++] != x) return false;
    return true;
  };
  if (is({L"--drivers"}) || is({L"--lan", L"--drivers"}) || is({L"--install-mic"}) || is({L"--remove-setup"}))
    return L"laminar-host.exe";
  bool one = w.size() == 3 && w[0] == L"prompts" && w[2].size() == 44 && w[2].back() == L'=' &&
             w[2].find_first_not_of(L"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/") == 43;
  if ((one || (w.size() == 2 && (w[0] == L"on" || w[0] == L"off"))) && w[1].starts_with(L"S-1-") &&
      w[1].size() <= 184 && w[1].find_first_not_of(L"0123456789-", 1) == std::wstring::npos)
    return L"laminar-allow.exe";
  if (is({L"let"}) || is({L"setup"}) || is({L"remove"}) || is({L"clear"}) || (w.size() == 2 && w[0] == L"off" && digits(w[1].c_str())))
    return L"laminar-allow.exe";
  return nullptr;
}

// pe.py takes these offsets from the original. Nothing in the file we open
// can move the holes in the hash, or tell us where the program ends.
struct Image {
  DWORD checksum, entry, size;
  const char *digest;
};
constexpr Image host = HOST_IMAGE, allow = ALLOW_IMAGE;

bool ours(HANDLE file, const Image &want) {
  LARGE_INTEGER size;
  if (!GetFileSizeEx(file, &size) || size.QuadPart < want.size) return false;
  auto extra = size.QuadPart - want.size;
  if (extra && (extra <= 8 || extra > (1 << 20) || extra % 8)) return false;

  BCRYPT_ALG_HANDLE sha = nullptr;
  BCRYPT_HASH_HANDLE hash = nullptr;
  if (BCryptOpenAlgorithmProvider(&sha, BCRYPT_SHA256_ALGORITHM, nullptr, 0)) return false;
  if (BCryptCreateHash(sha, &hash, nullptr, 0, nullptr, 0, 0)) {
    BCryptCloseAlgorithmProvider(sha, 0);
    return false;
  }
  auto read = [&](void *data, DWORD bytes) {
    DWORD n;
    return ReadFile(file, data, bytes, &n, nullptr) && n == bytes;
  };
  auto take = [&](DWORD bytes) {
    BYTE part[1 << 16];
    while (bytes) {
      DWORD n = bytes < sizeof part ? bytes : sizeof part;
      if (!read(part, n) || BCryptHashData(hash, part, n, 0)) return false;
      bytes -= n;
    }
    return true;
  };
  DWORD checksum, entry[2];
  struct { DWORD length; WORD revision, type; } certificate;
  BYTE is[32]{};
  // Either no signature, or one WIN_CERTIFICATE right up to EOF.
  bool good = take(want.checksum) && read(&checksum, 4) &&
              take(want.entry - want.checksum - 4) && read(entry, 8) &&
              entry[0] == (extra ? want.size : 0) && entry[1] == extra &&
              take(want.size - want.entry - 8) &&
              (!extra || (read(&certificate, sizeof certificate) && certificate.length == extra &&
                          certificate.revision == 0x200 && certificate.type == 2)) &&
              !BCryptFinishHash(hash, is, sizeof is, 0);
  BCryptDestroyHash(hash);
  BCryptCloseAlgorithmProvider(sha, 0);
  std::string text;
  for (BYTE b : is) text += "0123456789abcdef"[b >> 4], text += "0123456789abcdef"[b & 15];
  return good && text == want.digest;
}

}  // namespace

int wmain(int argc, wchar_t **argv) {
  // Only System32 for any DLL loaded from here on; the link flag covers the imports.
  SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
  std::vector<std::wstring> words(argv + 1, argv + argc);
  const wchar_t *name = program(words);
  if (!name) return -2;
  wchar_t own[32768];
  DWORD n = GetModuleFileNameW(nullptr, own, 32768);
  if (!n || n >= 32768) return -3;
  std::wstring folder(own, n);
  folder.resize(folder.rfind(L'\\') + 1);
  std::wstring path = folder + name;
  // Read only for others, from now until it ends.
  HANDLE held = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
  if (held == INVALID_HANDLE_VALUE) return -4;
  if (!ours(held, !wcscmp(name, L"laminar-allow.exe") ? allow : host)) { CloseHandle(held); return -7; }
  // Where the open file really is: a folder on the way may be a link that is turned now.
  wchar_t real[32768];
  n = GetFinalPathNameByHandleW(held, real, 32768, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
  if (!n || n >= 32768) { CloseHandle(held); return -4; }
  path = real;
  // A server could give one program to the check and another to the start.
  if (path.rfind(L"\\\\?\\UNC\\", 0) == 0) { CloseHandle(held); return -4; }
  // The usual form for the program itself, which looks for things beside it.
  if (path.rfind(L"\\\\?\\", 0) == 0) path.erase(0, 4);
  folder = path.substr(0, path.rfind(L'\\') + 1);
  std::wstring line = L"\"" + path + L"\"";
  for (auto &w : words) line += L" " + w;  // the allowed words have no spaces or quotes
  STARTUPINFOW si{};
  si.cb = sizeof si;
  PROCESS_INFORMATION pi{};
  // No console for any of them: `let` opens a small window of its own for the digits.
  BOOL ok = CreateProcessW(path.c_str(), line.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr,
                           folder.c_str(), &si, &pi);
  if (!ok) { CloseHandle(held); return -5; }
  AllowSetForegroundWindow(pi.dwProcessId);  // its window or Windows' question comes to the front
  CloseHandle(pi.hThread);
  WaitForSingleObject(pi.hProcess, INFINITE);
  CloseHandle(held);
  DWORD code = DWORD(-6);
  GetExitCodeProcess(pi.hProcess, &code);
  CloseHandle(pi.hProcess);
  return int(code);
}
