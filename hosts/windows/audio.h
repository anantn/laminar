#include "note.h"
#include <mmdeviceapi.h>
#include <audioclient.h>
// WASAPI performs the shared-mode mix format conversion. No input
// endpoint, default device change, or stream in the reverse direction.
struct Loopback {
  ComPtr<IAudioClient> audio;
  ComPtr<IAudioCaptureClient> capture;
  // Reel trials clock the endpoint with digital silence. Never transmit
  // the owner's output mix in a benchmark, even if another app is playing.
  ComPtr<IAudioClient> silent;
  ComPtr<IAudioRenderClient> render;
  UINT32 capacity = 0;
  uint64_t frames = 0;
  void fill() {
    UINT32 used = 0;
    ok(silent->GetCurrentPadding(&used));
    if (used == capacity)
      return;
    BYTE *dst;
    ok(render->GetBuffer(capacity - used, &dst));
    ok(render->ReleaseBuffer(capacity - used, AUDCLNT_BUFFERFLAGS_SILENT));
  }
  // `output`: a test's own device instead of the default one.
  explicit Loopback(bool test, ComPtr<IMMDevice> output = nullptr) {
    ComPtr<IMMDeviceEnumerator> devices;
    ok(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER,
                        IID_PPV_ARGS(&devices)));
    if (!output)
      ok(devices->GetDefaultAudioEndpoint(eRender, eMultimedia, &output));
    ok(output->Activate(__uuidof(IAudioClient), CLSCTX_INPROC_SERVER, nullptr,
                        (void **)audio.GetAddressOf()));
    WAVEFORMATEX format = {WAVE_FORMAT_IEEE_FLOAT, 2, 48000, 384000, 8, 32, 0};
    if (test) {
      ok(output->Activate(__uuidof(IAudioClient), CLSCTX_INPROC_SERVER, nullptr,
                          (void **)silent.GetAddressOf()));
      ok(silent->Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 1000000,
                            0, &format, nullptr));
      ok(silent->GetService(IID_PPV_ARGS(&render)));
      ok(silent->GetBufferSize(&capacity));
      fill();
      ok(silent->Start());
    }
    ok(audio->Initialize(AUDCLNT_SHAREMODE_SHARED,
                         AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                             AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                         2000000, 0, &format, nullptr)); // ride out 200 ms host stalls
    ok(audio->GetService(IID_PPV_ARGS(&capture)));
    ok(audio->Start());
    note("WASAPI loopback 48 kHz stereo\n");
  }
  ~Loopback() {
    audio->Stop();
    if (silent)
      silent->Stop();
    note("WASAPI frames=%llu\n", static_cast<unsigned long long>(frames));
  }
  void pump(Live *live) {
    if (silent)
      fill();
    // Everything since the last picture, which can be more than 40 ms ago.
    for (int i = 0; i < 32; i++) {
      BYTE *data;
      UINT32 n;
      DWORD flags;
      HRESULT hr = capture->GetBuffer(&data, &n, &flags, nullptr, nullptr);
      if (hr == AUDCLNT_S_BUFFER_EMPTY)
        return;
      ok(hr);
      static const float silence[19200] = {};
      int rc = n <= 9600 // all of the 200 ms buffer
                   ? live_capture(live,
                                  silent || (flags & AUDCLNT_BUFFERFLAGS_SILENT) ? silence
                                                                                 : (float *)data,
                                  n)
                   : -1;
      ok(capture->ReleaseBuffer(n));
      frames += n;
      if (rc < 0)
        throw std::runtime_error("audio capture");
    }
  }
};

#include <endpointvolume.h>
// Mutes the default output for a session and puts it back afterwards, like the
// display layout. WASAPI loopback is taken before the endpoint mute (after the
// volume), so the viewer still hears everything. Only a change we made is
// undone, and a journal file covers a crash: it names the speakers, which may no
// longer be the default ones when the next start unmutes them.
struct SpeakerMute {
  ComPtr<IAudioEndpointVolume> volume;
  bool changed = false;
  static std::wstring journal() {
    wchar_t dir[32768];
    DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", dir, 32768);
    if (!n || n >= 32768)
      return {};
    return std::wstring(dir) + L"\\Laminar\\speakers-muted";
  }
  // The speakers with this id, or the default ones, whose id it then says.
  static ComPtr<IAudioEndpointVolume> endpoint(std::wstring &id) {
    ComPtr<IMMDeviceEnumerator> devices;
    ComPtr<IMMDevice> output;
    ComPtr<IAudioEndpointVolume> v;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&devices))) ||
        FAILED(id.empty() ? devices->GetDefaultAudioEndpoint(eRender, eMultimedia, &output)
                          : devices->GetDevice(id.c_str(), &output)) ||
        FAILED(output->Activate(__uuidof(IAudioEndpointVolume), CLSCTX_INPROC_SERVER, nullptr,
                                (void **)v.GetAddressOf())))
      return nullptr;
    if (id.empty()) {
      wchar_t *name = nullptr;
      if (FAILED(output->GetId(&name)))
        return nullptr;
      id = name;
      CoTaskMemFree(name);
    }
    return v;
  }
  // At startup: undo a mute left by a session that ended without cleanup.
  static void recover() {
    auto file = journal();
    HANDLE h = file.empty() ? INVALID_HANDLE_VALUE
                            : CreateFileW(file.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, 0, nullptr);
    if (h == INVALID_HANDLE_VALUE)
      return;
    wchar_t text[512];
    DWORD n = 0;
    bool read = ReadFile(h, text, sizeof(text), &n, nullptr);
    CloseHandle(h);
    if (!read)
      return;
    // Empty: from a version that didn't write down which.
    std::wstring id(text, n / sizeof(wchar_t));
    if (auto v = endpoint(id); v && SUCCEEDED(v->SetMute(FALSE, nullptr))) {
      DeleteFileW(file.c_str());
      fprintf(stderr, "speakers unmuted after an unfinished session\n");
    }
  }
  SpeakerMute() {
    std::wstring id;
    volume = endpoint(id);
    BOOL muted = TRUE;
    if (!volume || FAILED(volume->GetMute(&muted)) || muted)
      return;
    auto file = journal();
    if (file.empty())
      return;
    CreateDirectoryW((file.substr(0, file.rfind(L'\\'))).c_str(), nullptr);
    HANDLE h = CreateFileW(file.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, 0, nullptr);
    if (h == INVALID_HANDLE_VALUE)
      return; // no journal, no mute
    DWORD n = 0, bytes = DWORD(id.size() * sizeof(wchar_t));
    bool written = WriteFile(h, id.data(), bytes, &n, nullptr) && n == bytes;
    CloseHandle(h);
    changed = written && SUCCEEDED(volume->SetMute(TRUE, nullptr));
    if (!changed)
      DeleteFileW(file.c_str());
    note("speakers %s for the session\n", changed ? "muted" : "left playing");
  }
  ~SpeakerMute() {
    if (!changed)
      return;
    bool back = SUCCEEDED(volume->SetMute(FALSE, nullptr));
    if (back)
      DeleteFileW(journal().c_str());
    note(back ? "speakers restored\n" : "speakers not restored, the next start tries again\n");
  }
};
