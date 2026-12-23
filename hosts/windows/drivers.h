#pragma once
// The two drivers Laminar brings, both user mode and signed: a display of the
// viewer's size, and controllers. The administrator step that opens the firewall
// installs them. The first time Windows asks once more, whether to trust their
// publisher; we never answer that for anyone. Without the drivers sharing still
// works, with this PC's own screen.
#include <cfgmgr32.h>
#include <newdev.h>
#include <sddl.h>
#include <setupapi.h>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>

namespace drivers {
struct Driver {
  const wchar_t *hardware, *inf;
};
constexpr Driver all[] = {
    {L"Root\\SunshineVirtualDisplay", L"drivers\\display\\SunshineVirtualDisplayDriver.inf"},
    {L"ROOT\\VIBESHINEVIRTUALGAMEPAD", L"drivers\\pad\\VibeshineVhfGamepad.inf"},
};
struct Device {
  HDEVINFO set;
  SP_DEVINFO_DATA data{sizeof(SP_DEVINFO_DATA), {}, 0, 0};
  bool found = false;
  explicit Device(const wchar_t *hardware)
      : set(SetupDiGetClassDevsW(nullptr, L"ROOT", nullptr, DIGCF_ALLCLASSES)) {
    for (DWORD i = 0; !found && SetupDiEnumDeviceInfo(set, i, &data); i++) {
      wchar_t id[256]{};
      found = SetupDiGetDeviceRegistryPropertyW(set, &data, SPDRP_HARDWAREID, nullptr, (BYTE *)id,
                                                sizeof id - 4, nullptr) && !_wcsicmp(id, hardware);
    }
  }
  Device(const Device &) = delete;
  ~Device() { SetupDiDestroyDeviceInfoList(set); }
  bool runs() const {
    ULONG status = 0, problem = 0;
    return found && !CM_Get_DevNode_Status(&status, &problem, data.DevInst, 0) &&
           (status & DN_STARTED);
  }
};
inline bool add(const wchar_t *hardware, const wchar_t *inf) {
  GUID kind;
  wchar_t name[MAX_CLASS_NAME_LEN];
  if (!SetupDiGetINFClassW(inf, &kind, name, MAX_CLASS_NAME_LEN, nullptr)) return false;
  auto set = SetupDiCreateDeviceInfoList(&kind, nullptr);
  SP_DEVINFO_DATA d{sizeof d, {}, 0, 0};
  std::wstring ids(hardware);
  ids.append(2, 0);
  bool ok = SetupDiCreateDeviceInfoW(set, name, &kind, nullptr, nullptr, DICD_GENERATE_ID, &d) &&
            SetupDiSetDeviceRegistryPropertyW(set, &d, SPDRP_HARDWAREID, (const BYTE *)ids.data(),
                                              DWORD(ids.size() * 2)) &&
            SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, &d);
  SetupDiDestroyDeviceInfoList(set);
  return ok;
}
// Whether this access list lets people signed in at this PC read and write, by
// themselves or with everyone.
inline bool letsIn(const std::wstring &list) {
  PSECURITY_DESCRIPTOR d{};
  if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(list.c_str(), SDDL_REVISION_1, &d, nullptr))
    return false;
  BOOL has = FALSE, usual = FALSE;
  PACL acl{};
  bool yes = false;
  if (GetSecurityDescriptorDacl(d, &has, &acl, &usual) && has && acl)
    for (DWORD i = 0; i < acl->AceCount; i++) {
      ACCESS_ALLOWED_ACE *ace{};
      if (!GetAce(acl, i, reinterpret_cast<void **>(&ace)) || ace->Header.AceType != ACCESS_ALLOWED_ACE_TYPE ||
          !(IsWellKnownSid(&ace->SidStart, WinInteractiveSid) || IsWellKnownSid(&ace->SidStart, WinWorldSid)))
        continue;
      constexpr DWORD both = GENERIC_READ | GENERIC_WRITE, files = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
      yes |= (ace->Mask & GENERIC_ALL) || (ace->Mask & both) == both || (ace->Mask & files) == files;
    }
  LocalFree(d);
  return yes;
}
// Those we put in, so that only they go when Laminar does.
constexpr const wchar_t *ours = L"SOFTWARE\\Laminar\\Drivers";
inline void mark(const wchar_t *hardware, bool on) {
  DWORD one = 1;
  if (on) RegSetKeyValueW(HKEY_LOCAL_MACHINE, ours, hardware, REG_DWORD, &one, sizeof one);
  else RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, ours, hardware);
}
// The name under which Windows keeps this driver's package, oem12.inf for example, or
// nothing. Windows copies the INF as it is, so the same bytes are the same package.
// `sure` turns false when one couldn't be looked at that may be it.
inline std::wstring package(const std::wstring &inf, const std::wstring &folder, bool &sure) {
  auto read = [](const std::filesystem::path &file, std::string &all) {
    std::ifstream in(file, std::ios::binary);
    all.assign(std::istreambuf_iterator<char>(in), {});
    return in.good() || in.eof();
  };
  std::string own, other;
  WIN32_FIND_DATAW one;
  std::wstring name;
  HANDLE all = INVALID_HANDLE_VALUE;
  if (folder.empty() || !read(inf, own) || own.empty()) return sure = false, name;
  all = FindFirstFileW((folder + L"oem*.inf").c_str(), &one);
  if (all == INVALID_HANDLE_VALUE) {
    if (GetLastError() != ERROR_FILE_NOT_FOUND) sure = false;
    return name;
  }
  do {
    if (one.nFileSizeHigh || one.nFileSizeLow != own.size()) continue;
    if (!read(folder + one.cFileName, other) || other.size() != own.size()) sure = false;
    else if (other == own) name = one.cFileName;
  } while (name.empty() && FindNextFileW(all, &one));
  if (name.empty() && GetLastError() != ERROR_NO_MORE_FILES) sure = false;
  FindClose(all);
  return name;
}
inline std::wstring packages() {
  wchar_t windows[MAX_PATH];
  return GetSystemWindowsDirectoryW(windows, MAX_PATH) ? std::wstring(windows) + L"\\INF\\" : L"";
}
// The packages we brought to this PC. One that was there before us is never listed.
constexpr const wchar_t *brought = L"SOFTWARE\\Laminar\\Drivers\\Packages";
enum Result { In, NotIn, AfterRestart };
// What runs already stays as it is, also when another program brought it.
inline Result install(const Driver &d, const std::wstring &folder, HWND front) {
  BOOL restart = FALSE;
  bool ran = Device(d.hardware).runs(), added = false;
  if (!ran) {
    auto inf = folder + d.inf;
    if (GetFileAttributesW(inf.c_str()) == INVALID_FILE_ATTRIBUTES) return NotIn;
    added = !Device(d.hardware).found;
    // Whether it was there before us. When that can't be told, it isn't ours to remove later.
    bool sure = true, before = !package(inf, packages(), sure).empty() || !sure;
    bool put = (!added || add(d.hardware, inf.c_str())) &&
               UpdateDriverForPlugAndPlayDevicesW(front, d.hardware, inf.c_str(), INSTALLFLAG_FORCE, &restart);
    DWORD error = GetLastError();
    if (auto name = package(inf, packages(), sure); !before && !name.empty())
      RegSetKeyValueW(HKEY_LOCAL_MACHINE, brought, d.hardware, REG_SZ, name.c_str(), DWORD((name.size() + 1) * 2));
    if (!put) {
      fprintf(stderr, "%ls wasn't installed (0x%lx)\n", d.inf, error);
      Device left(d.hardware);
      if (added && left.found) DiUninstallDevice(nullptr, left.set, &left.data, 0, &restart);
      return NotIn;
    }
  }
  // The display's signed INF lets in only the system and its author's own service.
  // People signed in at this PC may use it too, as they may the controllers. What
  // is allowed already stays: another program may have brought the driver.
  Device device(d.hardware);
  if (added) mark(d.hardware, true);
  DWORD size = 0;
  std::wstring access;
  SetupDiGetDeviceRegistryPropertyW(device.set, &device.data, SPDRP_SECURITY_SDS, nullptr, nullptr, 0, &size);
  DWORD error = GetLastError();
  if (error == ERROR_INSUFFICIENT_BUFFER) {
    access.resize(size / 2 + 1);
    error = SetupDiGetDeviceRegistryPropertyW(device.set, &device.data, SPDRP_SECURITY_SDS, nullptr,
                                              (BYTE *)access.data(), size, nullptr) ? 0 : GetLastError();
    access.resize(wcslen(access.c_str()));
  } else if (error == ERROR_INVALID_DATA)
    error = 0; // it has no list of its own
  if (!error && !access.empty() && !letsIn(access)) {
    access += L"(A;;GRGW;;;IU)";
    if (!SetupDiSetDeviceRegistryPropertyW(device.set, &device.data, SPDRP_SECURITY_SDS,
                                           (const BYTE *)access.c_str(), DWORD((access.size() + 1) * 2)))
      error = GetLastError();
    // It counts from the device's next start. For one that ran before we came that is
    // this PC's next start: it may be showing someone's picture.
    else if (ran)
      restart = TRUE;
    else {
      CM_Disable_DevNode(device.data.DevInst, 0);
      CM_Enable_DevNode(device.data.DevInst, 0);
    }
  }
  if (error) {
    fprintf(stderr, "Who may use %ls can't be read or changed (%lu)\n", d.hardware, error);
    return NotIn;
  }
  return restart ? AfterRestart : device.runs() ? In : NotIn;
}
// For Laminar's own removal. The display's access list names its author's service.
// While a PC has that service, the drivers stay: they are that program's too.
inline void remove(const std::wstring &folder) {
  PSID service{};
  wchar_t name[256], domain[256];
  DWORD n = 256, m = 256;
  SID_NAME_USE use;
  bool shared = !ConvertStringSidToSidW(L"S-1-5-80-2333729190-1599198784-3320592948-2337414441-3098439965", &service) ||
                LookupAccountSidW(nullptr, service, name, &n, domain, &m, &use);
  LocalFree(service);
  for (auto &d : all) {
    DWORD one = 0, size = sizeof one;
    if (shared) continue;
    if (!RegGetValueW(HKEY_LOCAL_MACHINE, ours, d.hardware, RRF_RT_REG_DWORD, nullptr, &one, &size)) {
      Device device(d.hardware);
      BOOL restart = FALSE;
      if (!device.found || DiUninstallDevice(nullptr, device.set, &device.data, 0, &restart)) mark(d.hardware, false);
    }
    // Then its package, if we brought it and that name is still this driver's. Without
    // SUOI_FORCEDELETE Windows itself refuses while any device uses it. The note goes only
    // once the package has. Known limits: it stays when its device needs a restart to go,
    // and a program that relies on ours without a device at the moment isn't seen. Before
    // another INF is ever shipped, note a checksum of the one that was brought: with a
    // changed one here the old package isn't recognised and stays.
    wchar_t kept[MAX_PATH]{};
    size = sizeof kept;
    if (RegGetValueW(HKEY_LOCAL_MACHINE, brought, d.hardware, RRF_RT_REG_SZ, nullptr, kept, &size)) continue;
    bool sure = true;
    if (!_wcsicmp(package(folder + d.inf, packages(), sure).c_str(), kept) && !SetupUninstallOEMInfW(kept, 0, nullptr))
      fprintf(stderr, "%ls stays (0x%lx)\n", kept, GetLastError());
    if (auto where = packages(); !where.empty() &&
        GetFileAttributesW((where + kept).c_str()) == INVALID_FILE_ATTRIBUTES &&
        GetLastError() == ERROR_FILE_NOT_FOUND)
      RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, brought, d.hardware);
  }
}
// The display may be there and closed to us, as with one that another program made: see openVirtualDisplay.
inline bool there() {
  return Device(all[0].hardware).runs() && Device(all[1].hardware).runs();
}
// Where this program is, with the drivers beside it.
inline std::wstring here() {
  wchar_t path[32768];
  std::wstring folder(path, GetModuleFileNameW(nullptr, path, 32768));
  folder.resize(folder.rfind(L'\\') + 1);
  return folder;
}
inline void remove() { remove(here()); }
inline Result install() {
  auto folder = here();
  // Windows' question belongs to a window in front, or it opens behind the app and
  // looks like a hang. Nothing of this one is seen.
  HWND front = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, L"STATIC", L"Laminar", WS_POPUP | WS_VISIBLE,
                               GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2, 0, 0,
                               nullptr, nullptr, nullptr, nullptr);
  SetForegroundWindow(front);
  AllowSetForegroundWindow(ASFW_ANY);
  Result all = In;
  for (auto &d : drivers::all) {
    auto one = install(d, folder, front);
    if (one != In) all = one;
    // Whoever says no to the first isn't asked about the second.
    if (one == NotIn) break;
  }
  DestroyWindow(front);
  return all;
}
} // namespace drivers
