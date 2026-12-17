// Windows.Graphics.Capture with an explicit monitor or our own test window.
// No picker, input events, border suppression or permission requests.
#include "note.h"
#include "tail.h"
#include <functional>
#include <string>
#include <roapi.h>
#include <winstring.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <atomic>
#include <memory>
namespace capture {
using namespace ABI::Windows::Graphics;
using namespace ABI::Windows::Graphics::Capture;
// A file beside the host's own program, whatever its working folder.
inline std::wstring besideProgram(const wchar_t *name) {
  wchar_t path[MAX_PATH];
  std::wstring dir(path, GetModuleFileNameW(nullptr, path, MAX_PATH));
  return dir.substr(0, dir.find_last_of(L'\\') + 1) + name;
}
template <class T> ComPtr<T> factory(const wchar_t *name) {
  HSTRING_HEADER header;
  HSTRING id;
  ok(WindowsCreateStringReference(name, wcslen(name), &header, &id));
  ComPtr<T> result;
  ok(RoGetActivationFactory(id, IID_PPV_ARGS(&result)));
  return result;
}
// How soon after a picture Windows may give the next one (Windows 11 24H2). Our toolchain's headers don't have it yet.
struct IGraphicsCaptureSession5 : IInspectable {
  virtual HRESULT STDMETHODCALLTYPE get_MinUpdateInterval(ABI::Windows::Foundation::TimeSpan *) = 0;
  virtual HRESULT STDMETHODCALLTYPE put_MinUpdateInterval(ABI::Windows::Foundation::TimeSpan) = 0;
};
constexpr IID pace_id = {0x67c0ea62, 0x1f85, 0x5061, {0x92, 0x5a, 0x23, 0x9b, 0xe0, 0xac, 0x09, 0xcb}};
template <class T> void close(ComPtr<T> &p) {
  ComPtr<ABI::Windows::Foundation::IClosable> c;
  if (p && SUCCEEDED(p.As(&c)))
    c->Close();
}
struct Source {
  ComPtr<IGraphicsCaptureItem> item;
  ComPtr<IDirect3D11CaptureFramePool> pool;
  ComPtr<IGraphicsCaptureSession> session;
  SizeInt32 size = {};
  uint64_t stamp = 0;
  CaptureTail tail;
  std::unique_ptr<Source> probe;
  uint64_t expires = 0;
  bool gap = true; // pictures before the next one may be missing from its list of changes
  // A capture can go silent with no error: on 22 Dec 2026 the Windows PC's stopped one
  // second into two sessions, while Windows was still switching its monitors
  // off, and the picture froze although the screen moved. While nothing comes,
  // a new session on the same item is tried after a growing wait (it always
  // gives one picture): soon in the first seconds, then 1, 2, 4 and 8 s.
  uint64_t born = 0, last = 0, trial = 0, step = 0;
  unsigned restarts = 0;
  uint64_t silent = 0;
  bool trialPicture = false; // this picture came from a trial after a silence
  bool lost = false; // the item itself is gone: the caller makes a new one
  unsigned refused = 0; // trials in a row that couldn't start
  // Set by Windows' Closed event on the item (its own thread).
  std::shared_ptr<std::atomic<bool>> closed = std::make_shared<std::atomic<bool>>(false);
  EventRegistrationToken closing{};
  void watch() {
    using Handler = ABI::Windows::Foundation::ITypedEventHandler<GraphicsCaptureItem *, IInspectable *>;
    // A plain COM object: the toolchain has no WRL Callback. Agile, so
    // Windows may call it on any thread.
    struct Closed final : Handler {
      std::atomic<ULONG> refs{1};
      std::shared_ptr<std::atomic<bool>> flag;
      HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void **out) override {
        if (id == __uuidof(IUnknown) || id == __uuidof(IAgileObject) || id == __uuidof(Handler)) {
          *out = static_cast<Handler *>(this);
          AddRef();
          return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
      }
      ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
      ULONG STDMETHODCALLTYPE Release() override {
        ULONG n = --refs;
        if (!n) delete this;
        return n;
      }
      HRESULT STDMETHODCALLTYPE Invoke(IGraphicsCaptureItem *, IInspectable *) override {
        flag->store(true);
        return S_OK;
      }
    };
    ComPtr<Closed> handler;
    handler.Attach(new Closed);
    handler->flag = closed;
    if (FAILED(item->add_Closed(handler.Get(), &closing)))
      note("Capture: no Closed event\n");
  }
  // Reuse the exact authorized capture item, never resolve another monitor.
  Source(IGraphicsCaptureItem *target, SizeInt32 dimensions) : item(target), size(dimensions) {}
  // The monitor asked for: after a refusal, `again` may find it under a new handle.
  HMONITOR monitor = nullptr;
  // patience: ms to wait for a display Windows doesn't accept yet (0: none).
  // again: the display's monitor looked up anew at every try. It may throw, to give up.
  // want: the size it has to have. For seconds after displays changed, Windows' capture
  // refuses the new one or still gives its old size, to every program alike. It goes on in the
  // same moment as the shell answers again (Windows PC, 24 Dec 2026: 0.8 to 2.4 s in 5 of 18
  // changes, over 5 s when several came at once).
  Source(HMONITOR target, HWND window, unsigned patience = 0, std::function<HMONITOR()> again = {}, SizeInt32 want = {}) : monitor(target) {
    bool newlyAttached = patience > 0;
    auto f =
        factory<IGraphicsCaptureItemInterop>(L"Windows.Graphics.Capture.GraphicsCaptureItem");
    if (window)
      ok(f->CreateForWindow(window, IID_PPV_ARGS(&item)));
    else {
      // A new target can appear in DisplayConfig before the compositor
      // accepts its monitor. Retry only that target, never the primary.
      auto began = live_clock();
      for (int attempt = 0;; ++attempt) {
        HRESULT result = f->CreateForMonitor(monitor, IID_PPV_ARGS(item.ReleaseAndGetAddressOf()));
        if (SUCCEEDED(result) && want.Width && SUCCEEDED(item->get_Size(&size)) &&
            (size.Width != want.Width || size.Height != want.Height))
          result = E_INVALIDARG;
        // After the wait the session ends. Mid-session the wait is short: it holds the input.
        if (!newlyAttached || result != E_INVALIDARG || live_clock() - began > patience * 1000000ull) {
          if (result == E_INVALIDARG && newlyAttached)
            note("Virtual monitor capture refused for %llu ms (%d tries)\n",
                 (unsigned long long)((live_clock() - began) / 1000000), attempt + 1);
          else if (newlyAttached)
            note("Capture item asked in %llu ms (try %d)\n",
                 (unsigned long long)((live_clock() - began) / 1000000), attempt + 1);
          ok(result);
          break;
        }
        if (!attempt)
          note("Waiting for virtual monitor capture\n");
        Sleep(50);
        if (again)
          if (HMONITOR now = again(); now && now != monitor) {
            note("Virtual monitor found under a new handle after %d tries\n", attempt + 1);
            monitor = now;
          }
      }
    }
    ok(item->get_Size(&size));
    note("WGC %dx%d\n", size.Width, size.Height);
    watch();
  }
  void configure(Display &d) {
    d.w = size.Width;
    d.h = size.Height;
    // The virtual path has already given this texture to the encoder.
    if (!d.encoder && !d.d3d12)
      d.frame = d.texture(d.w, d.h);
    d.stage = d.texture(d.w, d.h, nullptr, true);
    d.spare.Reset();
    d.full = d.pending = false;
    buffers = d.screenHz / std::max(d.hz, 1u) + 2;
  }
  // One for each refresh of the screen between two pictures we take, and two more. A full
  // pool drops the newest pictures and keeps the old ones.
  int buffers = 3;
  void start(ID3D11Device *d) {
    ComPtr<IDXGIDevice> dxgi;
    ok(d->QueryInterface(IID_PPV_ARGS(&dxgi)));
    ComPtr<IInspectable> inspect;
    ok(CreateDirect3D11DeviceFromDXGIDevice(dxgi.Get(), &inspect));
    ComPtr<DirectX::Direct3D11::IDirect3DDevice> gpu;
    ok(inspect.As(&gpu));
    auto f = factory<IDirect3D11CaptureFramePoolStatics2>(
        L"Windows.Graphics.Capture.Direct3D11CaptureFramePool");
    ok(f->CreateFreeThreaded(gpu.Get(), DirectX::DirectXPixelFormat_B8G8R8A8UIntNormalized, buffers,
                             size, &pool));
    ok(pool->CreateCaptureSession(item.Get(), &session));
    ComPtr<IGraphicsCaptureSession2> cursor;
    ok(session.As(&cursor));
    ok(cursor->put_IsCursorCaptureEnabled(false));
    // Left alone, Windows keeps its own least time between two pictures. With a screen that refreshes
    // about as often, one that comes a little early is left out.
    ComPtr<IGraphicsCaptureSession5> pace;
    ABI::Windows::Foundation::TimeSpan least{-1};
    if (SUCCEEDED(session->QueryInterface(pace_id, reinterpret_cast<void **>(pace.GetAddressOf())))) {
      pace->get_MinUpdateInterval(&least);
      auto set = pace->put_MinUpdateInterval({10000}); // 1 ms; 0 is said not to work
      note("Capture: least time between pictures was %.2f ms, now 1 ms: %s\n", least.Duration / 1e4, SUCCEEDED(set) ? "yes" : "refused");
    }
    ok(session->StartCapture());
  }
  // Which parts changed since the picture before. Empty on Windows before 11 24H2, which has no list.
  std::vector<D3D11_BOX> changes(IDirect3D11CaptureFrame *frame) {
    std::vector<D3D11_BOX> boxes;
    ComPtr<IDirect3D11CaptureFrame2> listed;
    ComPtr<ABI::Windows::Foundation::Collections::IVectorView<RectInt32>> list;
    unsigned count = 0;
    if (FAILED(frame->QueryInterface(IID_PPV_ARGS(&listed))) ||
        FAILED(listed->get_DirtyRegions(&list)) || !list || FAILED(list->get_Size(&count)))
      return boxes;
    for (unsigned i = 0; i < count; ++i) {
      RectInt32 r;
      ok(list->GetAt(i, &r));
      auto x = [&](int v) { return UINT(std::clamp<int>(v, 0, size.Width)); };
      auto y = [&](int v) { return UINT(std::clamp<int>(v, 0, size.Height)); };
      D3D11_BOX b{x(r.X), y(r.Y), 0, x(r.X + r.Width), y(r.Y + r.Height), 1};
      if (b.left < b.right && b.top < b.bottom)
        boxes.push_back(b);
    }
    return boxes;
  }
  // Follow each picture with Display::submit(), which uses its list of changes.
  bool next(Display &d) {
    if (!pool) {
      start(d.device.Get());
      born = last = live_clock();
    }
    if (closed->exchange(false)) {
      note("Capture item closed by Windows, %llu ms after the last picture\n",
           (unsigned long long)((live_clock() - last) / 1000000));
      lost = true;
      return false;
    }
    ComPtr<IDirect3D11CaptureFrame> frame;
    ok(pool->TryGetNextFrame(&frame));
    bool swapped = false;
    if (frame) {
      probe.reset();
    } else if (probe) {
      // Keep the original session if the verification pool goes silent.
      auto result = probe->pool->TryGetNextFrame(&frame);
      // Another size goes the normal way for a size change, from our own
      // session; a trial never ends the session over it.
      SizeInt32 trialSize{};
      if (frame && (FAILED(frame->get_ContentSize(&trialSize)) ||
                    trialSize.Width != size.Width || trialSize.Height != size.Height)) {
        close(frame);
        frame.Reset();
      }
      if (frame) {
        probe->session.Swap(session);
        probe->pool.Swap(pool);
        gap = true;
        swapped = true;
      }
      if (frame || FAILED(result) || live_clock() >= expires)
        probe.reset();
    } else if (bool quiet = silence(live_clock()); quiet || tail.verify(live_clock())) {
      // Request a new initial picture even if no more damage follows
      // a click or release. Only retire the old pool on a successful
      // handover. The ordinary full-frame comparison suppresses duplicates.
      try {
        auto began = live_clock();
        probe = std::make_unique<Source>(item.Get(), size);
        probe->buffers = buffers;
        probe->start(d.device.Get());
        // On the thread that also takes input: worth knowing if it's slow.
        if (auto took = live_clock() - began; took > 5000000)
          note("Capture trial took %llu ms to start\n", (unsigned long long)(took / 1000000));
        expires = live_clock() + 100000000;
      } catch (const std::exception &e) {
        probe.reset();
        fprintf(stderr, "Trailing WGC refresh unavailable: %s\n", e.what());
        // A still screen gives no pictures either, and Windows may refuse a
        // second capture beside a working one: only three refusals in a row,
        // with the wait between trials grown to seconds, count as gone.
        if (quiet && ++refused >= 3 && step >= 4000000000ull) {
          note("Capture gone: %s\n", e.what());
          lost = true;
        }
      }
    }
    if (!frame)
      return false;
    refused = 0;
    auto arrived = live_clock();
    // A new session's first picture comes whether or not anything moved, so
    // the wait keeps growing. The caller counts it as a restart when the
    // engine finds it different (picked()).
    trialPicture = swapped && arrived - last > 200000000ull;
    if (trialPicture)
      silent = arrived - last;
    if (!swapped) {
      last = arrived;
      trial = step = 0;
    }
    // Take the newest of what waits. Each is a complete image, and their lists add up. When
    // all buffers were full, Windows may have skipped pictures before or after them, so
    // neither this list nor the next one can be trusted.
    d.changed = changes(frame.Get());
    bool listed = !d.changed.empty();
    int waited = 1;
    for (ComPtr<IDirect3D11CaptureFrame> newer; waited < buffers; ++waited) {
      ok(pool->TryGetNextFrame(newer.ReleaseAndGetAddressOf()));
      if (!newer)
        break;
      close(frame);
      frame.Swap(newer);
      auto more = changes(frame.Get());
      listed = listed && !more.empty();
      d.changed.insert(d.changed.end(), more.begin(), more.end());
    }
    const bool overrun = waited == buffers;
    if (gap || overrun || !listed)
      d.changed.clear();
    gap = overrun;
    // WGC reports capture time on the QPC timeline, in 100 ns units.
    ABI::Windows::Foundation::TimeSpan time;
    ok(frame->get_SystemRelativeTime(&time));
    LARGE_INTEGER now, freq;
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&now);
    auto age = now.QuadPart / freq.QuadPart * 10000000 +
               now.QuadPart % freq.QuadPart * 10000000 / freq.QuadPart - time.Duration;
    // Never earlier than the picture before, also from a new session.
    stamp = std::max(live_clock() - std::clamp<long long>(age, 0, 10000000) * 100, stamp + 1);
    tail.captured(stamp);
    SizeInt32 actual;
    ok(frame->get_ContentSize(&actual));
    if (actual.Width != size.Width || actual.Height != size.Height)
      throw std::runtime_error("Capture size changed, reconnect");
    ComPtr<DirectX::Direct3D11::IDirect3DSurface> surface;
    ok(frame->get_Surface(&surface));
    ComPtr<::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess> access;
    ok(surface.As(&access));
    Texture t;
    ok(access->GetInterface(IID_PPV_ARGS(&t)));
    d.context->CopyResource(d.frame.Get(), t.Get());
    close(frame);
    return true;
  }
  // After submitting a trial's picture: different from the last means the old
  // session had gone dead while the screen moved. Counted, for real use.
  void picked(bool changed) {
    // An equal picture is a sign of life: the screen rests. The wait stays at
    // most 8 s, so a capture that dies in a rest is noticed within that when
    // something changes by itself (a film starts without input).
    if (trialPicture && !changed) {
      last = live_clock();
    }
    if (trialPicture && changed)
      note("Capture restarted: %llu ms without a picture while the screen changed (%u this session)\n",
           (unsigned long long)(silent / 1000000), ++restarts);
    trialPicture = false;
  }
  // Whether to try a new session now: nothing has come for a while.
  bool silence(uint64_t now) {
    if (!last || probe)
      return false;
    if (!trial) {
      // The first trial: 250 ms into a silence in a session's first five
      // seconds, when a frozen picture is most likely and most seen.
      step = now - born < 5000000000ull ? 250000000ull : 1000000000ull;
      trial = last + step;
    }
    if (now < trial)
      return false;
    step = std::min<uint64_t>(step * 2, 8000000000ull);
    trial = now + step;
    return true;
  }
  ~Source() {
    if (closing.value && item)
      item->remove_Closed(closing);
    close(session);
    close(pool);
  }
};
} // namespace capture

// View-only exercise of the capture path. Never fall back to an entire
// monitor when the test requested an owned window.
struct Player {
  HWND window = nullptr;
  ComPtr<IDXGISwapChain> chain;
  Player(Display &d, HMONITOR monitor = nullptr) {
    MONITORINFO info{};
    info.cbSize = sizeof(info);
    if (monitor && !GetMonitorInfoW(monitor, &info))
      throw std::runtime_error("test monitor");
    window =
        CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, L"STATIC", L"Laminar reel", WS_POPUP,
                        info.rcMonitor.left, info.rcMonitor.top, d.w, d.h, nullptr, nullptr,
                        GetModuleHandleW(nullptr), nullptr);
    if (!window)
      throw std::runtime_error("test player");
    ComPtr<IDXGIDevice> dxgi;
    ok(d.device.As(&dxgi));
    ComPtr<IDXGIAdapter> adapter;
    ok(dxgi->GetAdapter(&adapter));
    ComPtr<IDXGIFactory> factory;
    ok(adapter->GetParent(IID_PPV_ARGS(&factory)));
    DXGI_SWAP_CHAIN_DESC desc = {};
    desc.BufferDesc.Width = d.w;
    desc.BufferDesc.Height = d.h;
    desc.BufferDesc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.OutputWindow = window;
    desc.Windowed = TRUE;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    ok(factory->CreateSwapChain(d.device.Get(), &desc, &chain));
    if (!monitor) {
      ShowWindow(window, SW_SHOWNOACTIVATE);
    } else if (MonitorFromWindow(window, MONITOR_DEFAULTTONULL) != monitor ||
               !SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0,
                             SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW)) {
      throw std::runtime_error("test window placement");
    }
  }
  void present(Display &d, int tick) {
    MSG msg;
    while (PeekMessageW(&msg, window, 0, 0, PM_REMOVE))
      DispatchMessageW(&msg);
    if (!IsWindow(window))
      throw std::runtime_error("player closed");
    Texture back;
    ok(chain->GetBuffer(0, IID_PPV_ARGS(&back)));
    if (d.w == 1920 && d.h == 1080)
      d.context->CopyResource(back.Get(), d.reel[tick].Get());
    else
      d.resize(d.reel[tick].Get(), back.Get(), d.w, d.h);
    ok(chain->Present(0, 0));
  }
  ~Player() { DestroyWindow(window); }
};
