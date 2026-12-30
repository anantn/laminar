#pragma once
// --lan: listen on this PC's own Ethernet and Wi-Fi too. Windows marks each
// network Private or Public; Public ones (a café, a hotel) are skipped
// unless --lan-public says otherwise. The core asks per interface, every
// time it rechecks the addresses, so a network changed to Public is left.
#include <netfw.h>
#include <netlistmgr.h>
#include <vector>

namespace lan {
inline bool publicToo = false;

// Category of the network an interface is connected to, by interface index.
// Unknown networks count as Public.
extern "C" inline int32_t allow(uint32_t index) {
  (void)CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  INetworkListManager *manager = nullptr;
  if (FAILED(CoCreateInstance(CLSID_NetworkListManager, nullptr, CLSCTX_ALL, IID_INetworkListManager,
                              reinterpret_cast<void **>(&manager))))
    return 0;
  int32_t result = 0;
  IEnumNetworkConnections *connections = nullptr;
  if (SUCCEEDED(manager->GetNetworkConnections(&connections))) {
    INetworkConnection *connection = nullptr;
    while (connections->Next(1, &connection, nullptr) == S_OK) {
      GUID adapter{};
      NET_LUID luid{};
      NET_IFINDEX found = 0;
      if (SUCCEEDED(connection->GetAdapterId(&adapter)) &&
          ConvertInterfaceGuidToLuid(&adapter, &luid) == NO_ERROR &&
          ConvertInterfaceLuidToIndex(&luid, &found) == NO_ERROR && found == index) {
        INetwork *network = nullptr;
        NLM_NETWORK_CATEGORY category = NLM_NETWORK_CATEGORY_PUBLIC;
        if (SUCCEEDED(connection->GetNetwork(&network))) {
          network->GetCategory(&category);
          network->Release();
        }
        result = category != NLM_NETWORK_CATEGORY_PUBLIC || publicToo;
      }
      connection->Release();
      if (result)
        break;
    }
    connections->Release();
  }
  manager->Release();
  return result;
}

// What matters of an inbound firewall rule for this executable.
struct Rule {
  long profiles;
  bool allows;
  long protocol = 256; // any
};

// Do these rules let this network's devices in? `on` has a bit for each kind of
// network connected now whose firewall is on. A blocking rule wins, and Windows
// makes two of those when its own question is answered with Cancel.
inline bool lets(const std::vector<Rule> &rules, long on, long protocol = NET_FW_IP_PROTOCOL_UDP) {
  long open = 0;
  for (auto &r : rules) {
    if (r.protocol != 256 && r.protocol != protocol) continue;
    if (!r.allows && (r.profiles & on)) return false;
    if (r.allows) open |= r.profiles;
  }
  return !(on & ~open);
}

// Can devices on this network reach this PC through Windows Firewall? Reading
// needs no administrator rights. 1 yes, 0 no, -1 it couldn't be read. `program`
// asks for another executable (tests).
inline int open(const wchar_t *program, long wanted = NET_FW_IP_PROTOCOL_UDP) {
  (void)CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  wchar_t exe[MAX_PATH]{};
  if (program) wcsncpy(exe, program, MAX_PATH - 1);
  else GetModuleFileNameW(nullptr, exe, MAX_PATH);
  INetFwPolicy2 *policy = nullptr;
  if (FAILED(CoCreateInstance(__uuidof(NetFwPolicy2), nullptr, CLSCTX_INPROC_SERVER, __uuidof(INetFwPolicy2),
                              reinterpret_cast<void **>(&policy))))
    return -1;
  int result = -1;
  long current = 0, on = 0;
  bool shut = false;
  INetFwRules *all = nullptr;
  IUnknown *unknown = nullptr;
  IEnumVARIANT *each = nullptr;
  std::vector<Rule> rules;
  if (FAILED(policy->get_CurrentProfileTypes(&current))) goto done;
  for (auto profile : {NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC}) {
    VARIANT_BOOL enabled = VARIANT_TRUE, none = VARIANT_FALSE;
    if (!(current & profile)) continue;
    if (FAILED(policy->get_FirewallEnabled(profile, &enabled))) goto done;
    if (!enabled) continue;
    on |= profile;
    // "Block all incoming connections, including those in the list".
    if (SUCCEEDED(policy->get_BlockAllInboundTraffic(profile, &none)) && none) shut = true;
  }
  if (FAILED(policy->get_Rules(&all)) || FAILED(all->get__NewEnum(&unknown)) ||
      FAILED(unknown->QueryInterface(IID_PPV_ARGS(&each))))
    goto done;
  for (VARIANT v; VariantInit(&v), each->Next(1, &v, nullptr) == S_OK; VariantClear(&v)) {
    INetFwRule *rule = nullptr;
    if (v.vt != VT_DISPATCH || FAILED(v.pdispVal->QueryInterface(IID_PPV_ARGS(&rule)))) continue;
    BSTR name = nullptr;
    NET_FW_RULE_DIRECTION way = NET_FW_RULE_DIR_OUT;
    VARIANT_BOOL enabled = VARIANT_FALSE;
    NET_FW_ACTION action = NET_FW_ACTION_BLOCK;
    long profiles = 0, protocol = 0;
    wchar_t path[MAX_PATH]{};
    if (SUCCEEDED(rule->get_ApplicationName(&name)) && name &&
        ExpandEnvironmentStringsW(name, path, MAX_PATH) && !_wcsicmp(path, exe) &&
        SUCCEEDED(rule->get_Direction(&way)) && way == NET_FW_RULE_DIR_IN &&
        SUCCEEDED(rule->get_Enabled(&enabled)) && enabled && SUCCEEDED(rule->get_Action(&action)) &&
        SUCCEEDED(rule->get_Profiles(&profiles)) && SUCCEEDED(rule->get_Protocol(&protocol)) &&
        // 256 is every protocol.
        (protocol == 256 || protocol == wanted)) {
      // An invite listens on a random port. A single allowed TCP port won't do.
      BSTR ports = nullptr;
      if (protocol != NET_FW_IP_PROTOCOL_TCP || action == NET_FW_ACTION_BLOCK ||
          (SUCCEEDED(rule->get_LocalPorts(&ports)) && ports && !wcscmp(ports, L"*")))
        rules.push_back({profiles, action == NET_FW_ACTION_ALLOW, protocol});
      SysFreeString(ports);
    }
    SysFreeString(name);
    rule->Release();
  }
  result = !shut && lets(rules, on, wanted);
done:
  if (each) each->Release();
  if (unknown) unknown->Release();
  if (all) all->Release();
  policy->Release();
  return result;
}

// One inbound rule for this executable, open only to this network's own
// subnet and the tailnet, never the internet, whatever the network's mark.
// Run elevated (the app's setup does). Replaces every earlier rule for it,
// also the two that block it, which Windows adds after a Cancel.
inline int firewall(bool on = true) {
  wchar_t exe[MAX_PATH]{};
  GetModuleFileNameW(nullptr, exe, MAX_PATH);
  // Elevated: never search the current folder or PATH for netsh.
  wchar_t system[MAX_PATH]{};
  if (!GetSystemDirectoryW(system, MAX_PATH)) return 1;
  std::wstring netsh = std::wstring(system) + L"\\netsh.exe";
  auto run = [&](std::wstring args) {
    std::wstring line = L"\"" + netsh + L"\" " + args;
    STARTUPINFOW si{};
    si.cb = sizeof si;
    PROCESS_INFORMATION pi{};
    if (!CreateProcessW(netsh.c_str(), line.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr,
                        nullptr, &si, &pi))
      return DWORD(1);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return code;
  };
  std::wstring name = L"name=\"Laminar (this network and tailnet)\"";
  run(L"advfirewall firewall delete rule " + name);
  run(L"advfirewall firewall delete rule name=all dir=in program=\"" + std::wstring(exe) + L"\"");
  if (!on) return 0;
  DWORD code = run(L"advfirewall firewall add rule " + name +
                   L" dir=in action=allow enable=yes profile=any protocol=any"
                   L" remoteip=LocalSubnet,100.64.0.0/10 program=\"" + exe + L"\"");
  fprintf(stderr, code == 0 ? "Firewall rule added\n" : "Firewall rule failed (%lu)\n", code);
  return code == 0 ? 0 : 1;
}
} // namespace lan
