#pragma once

// DNS-SD: one registration per interface the host listens on (the --bind
// address's, and with --lan each of this network's addresses the host
// listens on), each answering with that interface's own address. With
// --lan the set follows address changes and network marks (Public or
// Private), so a network the host skips never hears about it. The DNS
// client owns each request until its deregistration completes, so retired
// requests are kept for the life of the process.
class Advertisement {
  struct Entry {
    DNS_SERVICE_REGISTER_REQUEST request{};
    ULONG index = 0;
    IN_ADDR address{};
  };
  // Windows announces its entry as the only one of its kind (the PTR record
  // has the cache-flush bit), so Macs and phones drop every other computer
  // from their lists a second later, until they happen to ask again. So this
  // asks at once, for everyone: the others answer, and stay in the lists.
  // Windows announces a second time a second after the first.
  static void ask(IN_ADDR from) {
    static const char question[] = "\0\0\0\0\0\1\0\0\0\0\0\0"
                                   "\x08_laminar\x04_tcp\x05local\0\0\x0c\0\1";
    // Answers go to everyone only if the question comes from this port, which
    // Windows shares.
    sockaddr_in here{}, all{};
    here.sin_family = all.sin_family = AF_INET;
    here.sin_port = all.sin_port = htons(5353);
    here.sin_addr = from;
    all.sin_addr.S_un.S_addr = htonl(0xE00000FB);
    SOCKET s = socket(AF_INET, SOCK_DGRAM, 0);
    BOOL on = TRUE;
    DWORD hops = 255;
    bool sent = s != INVALID_SOCKET &&
                !setsockopt(s, SOL_SOCKET, SO_REUSEADDR, reinterpret_cast<char *>(&on), sizeof on) &&
                !setsockopt(s, IPPROTO_IP, IP_MULTICAST_IF, reinterpret_cast<char *>(&from), sizeof from) &&
                !setsockopt(s, IPPROTO_IP, IP_MULTICAST_TTL, reinterpret_cast<char *>(&hops), sizeof hops) &&
                !::bind(s, reinterpret_cast<sockaddr *>(&here), sizeof here) &&
                sendto(s, question, sizeof question - 1, 0, reinterpret_cast<sockaddr *>(&all), sizeof all) > 0;
    if (!sent)
      fprintf(stderr, "DNS-SD: the other computers weren't asked: %d\n", WSAGetLastError());
    if (s != INVALID_SOCKET)
      closesocket(s);
  }
  static void WINAPI complete(DWORD status, void *address, DNS_SERVICE_INSTANCE *result) {
    if (status != ERROR_SUCCESS)
      fprintf(stderr, "DNS-SD registration status %lu\n", status);
    else if (address)
      std::thread([from = *static_cast<IN_ADDR *>(address)] {
        for (int wait : {200, 1000, 1500}) {
          Sleep(wait);
          ask(from);
        }
      }).detach();
    if (result)
      DnsServiceFreeInstance(result);
  }

  std::wstring name;
  std::wstring value;
  WORD port = 0;
  IN_ADDR bind{};
  bool lanToo = false;
  std::mutex lock;
  std::vector<std::unique_ptr<Entry>> live, retired;
  HANDLE notification = nullptr;
  HANDLE changed = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  HANDLE quit = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  std::thread watcher;

  // The interface that owns an address of this computer.
  static ULONG owner(IN_ADDR ip) {
    ULONG size = 16 * 1024;
    std::vector<unsigned char> buffer(size);
    auto *list = reinterpret_cast<IP_ADAPTER_ADDRESSES *>(buffer.data());
    if (GetAdaptersAddresses(AF_INET, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST |
                                          GAA_FLAG_SKIP_DNS_SERVER,
                             nullptr, list, &size) == ERROR_BUFFER_OVERFLOW) {
      buffer.resize(size);
      list = reinterpret_cast<IP_ADAPTER_ADDRESSES *>(buffer.data());
      if (GetAdaptersAddresses(AF_INET, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST |
                                            GAA_FLAG_SKIP_DNS_SERVER,
                               nullptr, list, &size) != NO_ERROR)
        return 0;
    }
    for (auto *a = list; a; a = a->Next)
      for (auto *u = a->FirstUnicastAddress; u; u = u->Next)
        if (u->Address.lpSockaddr->sa_family == AF_INET &&
            reinterpret_cast<sockaddr_in *>(u->Address.lpSockaddr)->sin_addr.S_un.S_addr ==
                ip.S_un.S_addr)
          return a->IfIndex;
    return 0;
  }

  // Where the host listens now: interface index and that interface's address.
  std::vector<std::pair<ULONG, IN_ADDR>> wanted() {
    std::vector<std::pair<ULONG, IN_ADDR>> out;
    ULONG index = 0;
    if (bind.S_un.S_addr && bind.S_un.S_un_b.s_b1 != 127 && GetBestInterface(bind.S_un.S_addr, &index) == NO_ERROR)
      out.push_back({index, bind});
    if (lanToo) {
      char text[1024]{};
      if (live_lan_addresses(lan::allow, text, sizeof text) > 0) {
        std::string all = text;
        for (size_t at = 0; at <= all.size();) {
          size_t end = all.find(',', at);
          if (end == std::string::npos)
            end = all.size();
          IN_ADDR ip{};
          if (InetPtonA(AF_INET, all.substr(at, end - at).c_str(), &ip) == 1)
            if (ULONG i = owner(ip); i && std::none_of(out.begin(), out.end(), [&](auto &w) {
                  return w.first == i;
                }))
              out.push_back({i, ip});
          at = end + 1;
        }
      }
    }
    return out;
  }

  void update() {
    std::lock_guard guard(lock);
    auto want = wanted();
    auto same = [](const Entry &e, const std::pair<ULONG, IN_ADDR> &w) {
      return e.index == w.first && e.address.S_un.S_addr == w.second.S_un.S_addr;
    };
    // Withdraw what is no longer listened on.
    for (auto it = live.begin(); it != live.end();) {
      if (std::none_of(want.begin(), want.end(), [&](auto &w) { return same(**it, w); })) {
        // The same callback comes for this. Nothing is asked then: this network may
        // be left because it is marked Public now.
        (*it)->request.pQueryContext = nullptr;
        DnsServiceDeRegister(&(*it)->request, nullptr);
        retired.push_back(std::move(*it));
        it = live.erase(it);
      } else {
        ++it;
      }
    }
    // Announce the new ones.
    std::wstring instance = name + L"._laminar._tcp.local";
    std::wstring target = name + L".local";
    PCWSTR keys[] = {L"id"}, values[] = {value.c_str()};
    for (auto &w : want) {
      if (std::any_of(live.begin(), live.end(), [&](auto &e) { return same(*e, w); }))
        continue;
      auto e = std::make_unique<Entry>();
      e->index = w.first;
      e->address = w.second;
      e->request.Version = DNS_QUERY_REQUEST_VERSION1;
      e->request.InterfaceIndex = w.first;
      e->request.pRegisterCompletionCallback = complete;
      e->request.pQueryContext = &e->address;
      e->request.pServiceInstance =
          DnsServiceConstructInstance(instance.c_str(), target.c_str(), &e->address.S_un.S_addr,
                                      nullptr, port, 0, 0, 1, keys, values);
      if (!e->request.pServiceInstance) {
        fprintf(stderr, "DNS-SD instance unavailable\n");
        continue;
      }
      DWORD status = DnsServiceRegister(&e->request, nullptr);
      if (status != DNS_REQUEST_PENDING && status != ERROR_SUCCESS) {
        fprintf(stderr, "DNS-SD registration error %lu\n", status);
        continue;
      }
      live.push_back(std::move(e));
    }
  }

  static void WINAPI addressChanged(void *self, MIB_UNICASTIPADDRESS_ROW *, MIB_NOTIFICATION_TYPE) {
    SetEvent(static_cast<Advertisement *>(self)->changed);
  }

public:
  // `kept`: the one address of an earlier host; `listen` is loopback then.
  Advertisement(Live *live, const Settings &settings, const std::string &listen,
                const std::string &kept = {}, bool lanToo = false)
      : lanToo(lanToo) {
    wchar_t computer[256]{};
    DWORD size = 256;
    if (!GetComputerNameExW(ComputerNameDnsHostname, computer, &size))
      return;
    name = computer;
    char utf8[256]{};
    if (WideCharToMultiByte(CP_UTF8, 0, computer, -1, utf8, sizeof(utf8), nullptr, nullptr))
      live_set_computer(live, utf8);
    if (listen.empty())
      return;
    int p = live_lan_port(live, listen.c_str());
    char id[33]{};
    if (p <= 0 || live_discovery_id(live, &settings, id) <= 0)
      return;
    port = WORD(p);
    value.assign(id, id + 32);
    // `--bind auto:` (loopback here) leaves only this network's addresses.
    InetPtonA(AF_INET, (kept.empty() ? listen.substr(0, listen.find(':')) : kept).c_str(), &bind);
    update();
    if (!lanToo)
      return;
    // Off the streaming thread: address changes wake it at once; a network's
    // mark changing (Public to Private) is caught within 30 seconds.
    NotifyUnicastIpAddressChange(AF_INET, addressChanged, this, FALSE, &notification);
    watcher = std::thread([this] {
      HANDLE both[] = {quit, changed};
      for (;;) {
        DWORD r = WaitForMultipleObjects(2, both, FALSE, 30'000);
        if (r == WAIT_OBJECT_0)
          return;
        if (r == WAIT_OBJECT_0 + 1)
          Sleep(500); // let a burst of changes settle
        update();
      }
    });
  }
  ~Advertisement() {
    if (notification)
      CancelMibChangeNotify2(notification);
    SetEvent(quit);
    if (watcher.joinable())
      watcher.join();
    // Requests stay allocated: the process is ending and the DNS client may
    // still complete them.
    for (auto &e : live)
      e.release();
    for (auto &e : retired)
      e.release();
  }
  Advertisement(const Advertisement &) = delete;
  Advertisement &operator=(const Advertisement &) = delete;
};
