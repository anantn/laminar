#include <initguid.h>
#include <functiondiscoverykeys_devpkey.h>
#include <newdev.h>
#include <audiopolicy.h>
#include <array>
#include <atomic>
#include <string>
#include <thread>
#include <vector>
DEFINE_PROPERTYKEY(PKEY_AudioEngine_DeviceFormat, 0xf19f064d, 0x082c, 0x4e27, 0xbc, 0x73, 0x68, 0x82,
                   0xa1, 0xbb, 0x8e, 0x4c, 0);
// The viewer's voice goes to a virtual cable: played into its speaker end,
// recorded by apps from its microphone end. Windows has no virtual microphone
// without a signed kernel driver, so this uses the one that comes with Steam.
// That driver hands raw samples across, whatever the two ends are set to, so
// the speaker end is opened exclusively in the microphone end's own format.
struct Cable {
  ComPtr<IAudioClient> audio;
  ComPtr<IAudioRenderClient> render;
  WAVEFORMATEX format{};
  std::vector<BYTE> samples;
  uint64_t decoded = 0, heard = 0, next = 0, pumped = 0;
  bool running = false;
  double at = 0; // next output frame, in 48 kHz samples from the start of the block
  float last = 0;

  static ComPtr<IMMDevice> find(EDataFlow end = eRender) {
    ComPtr<IMMDeviceEnumerator> devices;
    ComPtr<IMMDeviceCollection> list;
    UINT count = 0;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&devices))) ||
        FAILED(devices->EnumAudioEndpoints(end, DEVICE_STATE_ACTIVE, &list)) ||
        FAILED(list->GetCount(&count)))
      return nullptr;
    for (UINT i = 0; i < count; i++) {
      ComPtr<IMMDevice> device;
      if (FAILED(list->Item(i, &device))) continue;
      bool found = false;
      property(device.Get(), PKEY_DeviceInterface_FriendlyName, [&](const PROPVARIANT &name) {
        found = name.vt == VT_LPWSTR && !wcscmp(name.pwszVal, L"Steam Streaming Microphone");
      });
      if (found) return device;
    }
    return nullptr;
  }
  static void property(IMMDevice *device, const PROPERTYKEY &key, auto use) {
    ComPtr<IPropertyStore> store;
    PROPVARIANT value;
    PropVariantInit(&value);
    if (SUCCEEDED(device->OpenPropertyStore(STGM_READ, &store)) && SUCCEEDED(store->GetValue(key, &value)))
      use(value);
    PropVariantClear(&value);
  }
  // The app's install point: Steam's own signed driver, from the Steam folder.
  // Needs administrator rights. False without Steam or if Windows refuses.
  static bool install() {
    wchar_t dir[MAX_PATH];
    DWORD size = sizeof(dir);
    if (RegGetValueW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\WOW6432Node\\Valve\\Steam", L"InstallPath",
                     RRF_RT_REG_SZ, nullptr, dir, &size))
      return false;
    auto inf = std::wstring(dir) + L"\\drivers\\Windows10\\x64\\SteamStreamingMicrophone.inf";
    return DiInstallDriverW(nullptr, inf.c_str(), 0, nullptr);
  }

  // No cable, or one that won't open, means no microphone. Never fail the session.
  Cable() {
    auto speaker = find(), microphone = find(eCapture);
    if (!speaker || !microphone ||
        FAILED(speaker->Activate(__uuidof(IAudioClient), CLSCTX_INPROC_SERVER, nullptr,
                                 (void **)audio.GetAddressOf())))
      return;
    HRESULT hr = E_FAIL;
    property(microphone.Get(), PKEY_AudioEngine_DeviceFormat, [&](const PROPVARIANT &value) {
      if (value.vt != VT_BLOB || value.blob.cbSize < sizeof(WAVEFORMATEX)) return;
      auto wanted = reinterpret_cast<const WAVEFORMATEX *>(value.blob.pBlobData);
      if (wanted->wBitsPerSample < 16) return;
      format = *wanted;
      hr = audio->Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, 800000, 100000, wanted, nullptr);
    });
    if (SUCCEEDED(hr)) hr = audio->GetService(IID_PPV_ARGS(&render));
    if (FAILED(hr)) fprintf(stderr, "Virtual microphone unavailable: %08lx\n", (unsigned long)hr);
  }
  ~Cable() {
    if (running) audio->Stop();
  }
  // 10 ms of 48 kHz voice as integer samples in the cable's rate and channels.
  void convert(const float *in) {
    const double step = 48000. / format.nSamplesPerSec;
    const int bytes = format.wBitsPerSample / 8;
    samples.clear();
    for (; at < 480; at += step) {
      int i = int(at);
      float a = i ? in[i - 1] : last, v = a + (in[i] - a) * float(at - i);
      int32_t n = int32_t(std::clamp(v, -1.f, 1.f) * 2147483520.f);
      auto top = reinterpret_cast<BYTE *>(&n) + 4 - bytes;
      for (int c = 0; c < format.nChannels; c++) samples.insert(samples.end(), top, top + bytes);
    }
    at -= 480;
    last = in[479];
  }
  // Keep about 40 ms queued while voice arrives: with less the driver, which
  // copies in coarse steps, repeats old sound. Blocks leave the jitter buffer
  // every 10 ms, a little faster while the queue is short, never in a burst:
  // that would run past packets still on their way.
  void pump(Live *live) {
    const uint64_t now = live_clock();
    const UINT32 ms = format.nSamplesPerSec / 1000;
    // After a pause decode what the queue ran out waiting for and drop it, or
    // the delay would grow by every pause until the buffer gives up.
    if (now > next + 40'000'000) next = now;
    for (pumped = std::max(pumped, now - std::min<uint64_t>(now, 250'000'000)); now > pumped + 50'000'000; pumped += 10'000'000) {
      float missed[480];
      AudioStamp stamp{};
      live_render(live, missed, &stamp);
    }
    pumped = now;
    for (UINT32 queued = 0; render && now >= next; ) {
      if (running && FAILED(audio->GetCurrentPadding(&queued))) return;
      if (queued >= 50 * ms) return;
      next += queued < 40 * ms ? 9'000'000 : 10'000'000;
      float block[480]{};
      AudioStamp stamp{};
      if (live_render(live, block, &stamp) == 1 && stamp.decoded != decoded) {
        decoded = stamp.decoded;
        heard = now;
        if (!running) {
          if (!put(30 * ms, true)) return;
          running = SUCCEEDED(audio->Start());
        }
      }
      if (!running) return;
      if (now - heard > 1'000'000'000) {
        running = false;
        audio->Stop();
        audio->Reset();
        return;
      }
      convert(block);
      put(UINT32(samples.size() / format.nBlockAlign), false);
    }
  }
  bool put(UINT32 frames, bool silent) {
    BYTE *out;
    if (FAILED(render->GetBuffer(frames, &out))) return false;
    if (!silent) memcpy(out, samples.data(), samples.size());
    return SUCCEEDED(render->ReleaseBuffer(frames, silent ? AUDCLNT_BUFFERFLAGS_SILENT : 0));
  }
};
// Whether an app is recording from the cable's microphone end. Windows keeps a
// list of who uses a device; only whether one of them is running is read, on a
// thread of its own because asking can wait for the audio service.
struct Listeners {
  std::atomic<bool> on = false;
  std::jthread thread{[this](std::stop_token stop) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    {
      ComPtr<IAudioSessionManager2> manager;
      for (int wait = 0; !stop.stop_requested(); Sleep(50)) {
        if (!manager && wait-- <= 0) {
          wait = 20; // the device may be gone: look for it once a second
          if (auto microphone = Cable::find(eCapture))
            microphone->Activate(__uuidof(IAudioSessionManager2), CLSCTX_INPROC_SERVER, nullptr, (void **)manager.GetAddressOf());
        }
        bool used = false;
        if (manager && !running(manager.Get(), used)) manager.Reset(), used = false;
        on = used;
      }
    }
    CoUninitialize();
  }};
  static bool running(IAudioSessionManager2 *manager, bool &used) {
    ComPtr<IAudioSessionEnumerator> list;
    int count = 0;
    if (FAILED(manager->GetSessionEnumerator(&list)) || FAILED(list->GetCount(&count))) return false;
    for (int i = 0; i < count && !used; i++) {
      ComPtr<IAudioSessionControl> app;
      AudioSessionState state;
      used = SUCCEEDED(list->GetSession(i, &app)) && SUCCEEDED(app->GetState(&state)) && state == AudioSessionStateActive;
    }
    return true;
  }
};
// Windows has no public call to choose the default device. This is what its own
// sound settings use, unchanged since Windows 7.
struct PolicyConfig : IUnknown {
  static constexpr GUID client = {0x870af99c, 0x171d, 0x4f9e, {0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9}};
  static constexpr IID iid = {0xf8679f50, 0x850a, 0x41cf, {0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8}};
  virtual HRESULT STDMETHODCALLTYPE GetMixFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE ResetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetDeviceFormat() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetProcessingPeriod() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetProcessingPeriod() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetShareMode() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetShareMode() = 0;
  virtual HRESULT STDMETHODCALLTYPE GetPropertyValue() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetPropertyValue() = 0;
  virtual HRESULT STDMETHODCALLTYPE SetDefaultEndpoint(PCWSTR id, ERole role) = 0;
  virtual HRESULT STDMETHODCALLTYPE SetEndpointVisibility() = 0;
};
// Many apps record from the default microphone and offer no choice. So the cable
// is the default while the viewer has its microphone switched on, and then the
// person's own again. Those are on file first: after a crash the next start puts
// them back. Another choice made meanwhile stays. Windows keeps one default for
// each of three roles, and each is followed by itself.
struct DefaultInput {
  bool on = false;
  std::jthread work; // may wait for the audio service

  using Roles = std::array<std::wstring, 3>;
  static std::wstring file() {
    wchar_t dir[32768];
    DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", dir, 32768);
    return !n || n >= 32768 ? std::wstring() : std::wstring(dir) + L"\\Laminar\\microphone-before";
  }
  static std::wstring id(IMMDevice *device) {
    wchar_t *text = nullptr;
    if (!device || FAILED(device->GetId(&text))) return {};
    std::wstring id = text;
    CoTaskMemFree(text);
    return id;
  }
  static ComPtr<IMMDeviceEnumerator> devices() {
    ComPtr<IMMDeviceEnumerator> all;
    (void)CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&all));
    return all;
  }
  static Roles now() {
    Roles roles;
    if (auto all = devices())
      for (int r = 0; r < 3; r++) {
        ComPtr<IMMDevice> device;
        if (SUCCEEDED(all->GetDefaultAudioEndpoint(eCapture, ERole(r), &device))) roles[r] = id(device.Get());
      }
    return roles;
  }
  static bool present(const std::wstring &id) {
    auto all = devices();
    ComPtr<IMMDevice> device;
    DWORD state = 0;
    return all && !id.empty() && SUCCEEDED(all->GetDevice(id.c_str(), &device)) && SUCCEEDED(device->GetState(&state)) && state == DEVICE_STATE_ACTIVE;
  }
  static bool choose(const std::wstring &id, int role) {
    ComPtr<PolicyConfig> policy;
    return SUCCEEDED(CoCreateInstance(PolicyConfig::client, nullptr, CLSCTX_INPROC_SERVER, PolicyConfig::iid, (void **)policy.GetAddressOf())) &&
           SUCCEEDED(policy->SetDefaultEndpoint(id.c_str(), ERole(role)));
  }
  static void take() {
    auto ours = id(Cable::find(eCapture).Get());
    auto before = now();
    if (ours.empty() || file().empty() || before == Roles{ours, ours, ours}) return;
    // One line for each role, ours first. Ids are plain ASCII.
    std::string text;
    for (auto &line : {ours, before[0], before[1], before[2]}) text += std::string(line.begin(), line.end()) + "\n";
    CreateDirectoryW(file().substr(0, file().rfind(L'\\')).c_str(), nullptr);
    HANDLE h = CreateFileW(file().c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_FLAG_WRITE_THROUGH, nullptr);
    if (h == INVALID_HANDLE_VALUE) return;
    DWORD wrote = 0;
    bool saved = WriteFile(h, text.data(), DWORD(text.size()), &wrote, nullptr) && wrote == text.size();
    CloseHandle(h);
    int changed = 0;
    for (int r = 0; saved && r < 3; r++) changed += before[r] != ours && choose(ours, r);
    if (!changed) DeleteFileW(file().c_str());
    fprintf(stderr, "Default microphone: %s\n", changed ? "the viewer's" : "unchanged, Windows refused");
  }
  static void putBack() {
    if (file().empty()) return;
    HANDLE h = CreateFileW(file().c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
    if (h == INVALID_HANDLE_VALUE) return;
    char text[4096];
    DWORD n = 0;
    (void)ReadFile(h, text, sizeof text, &n, nullptr);
    CloseHandle(h);
    std::array<std::wstring, 4> lines;
    for (size_t at = 0, line = 0; at < n && line < 4; at++) text[at] == '\n' ? void(line++) : void(lines[line] += wchar_t(text[at]));
    auto current = now();
    bool back = true;
    for (int r = 0; r < 3; r++)
      if (auto &before = lines[r + 1]; current[r] == lines[0] && before != lines[0] && present(before)) back &= choose(before, r);
    if (!back) return void(fprintf(stderr, "Default microphone: can't go back, the next start tries again\n"));
    DeleteFileW(file().c_str());
    fprintf(stderr, "Default microphone: the person's own again\n");
  }
  void follow(bool wanted) {
    if (wanted == on) return;
    on = wanted;
    // After the one before, which this waits for there and not here.
    work = std::jthread([wanted, last = std::move(work)]() mutable {
      last = {};
      CoInitializeEx(nullptr, COINIT_MULTITHREADED);
      wanted ? take() : putBack();
      CoUninitialize();
    });
  }
  // The session is over.
  ~DefaultInput() {
    work = {};
    if (on) putBack();
  }
};
