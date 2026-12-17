#include "note.h"
#include <atomic>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include "encoder.h"
#include "d3d12_encoder.h"
#include "mf_encoder.h"
using Microsoft::WRL::ComPtr;
using Texture = ComPtr<ID3D11Texture2D>;
static void ok(HRESULT result) {
  if (FAILED(result)) {
    fprintf(stderr, "HRESULT %08lx\n", result);
    throw std::runtime_error("Windows API failure");
  }
}
struct Display {
  ComPtr<ID3D11Device> device;
  ComPtr<ID3D11DeviceContext> context;
  ComPtr<IDXGIOutput1> output;
  ComPtr<ID3D11VertexShader> vs;
  ComPtr<ID3D11PixelShader> ps;
  ComPtr<ID3D11SamplerState> sampler;
  unsigned w = 0, h = 0, hz = 60, screenHz = 60; // what we send, and the screen's own rate
  // The virtual screen may run faster than the stream; see main.cpp where screenHz is chosen.
  // Encoder restarts since the last picture, for the session log.
  int restarts = 0;
  Texture frame, stage, scaled;
  // The parts of `frame` that changed since the last submit(), as the capture lists them.
  // Empty means unknown: copy everything.
  std::vector<D3D11_BOX> changed;
  // Windows' list misses a change now and then. So after a copy of the listed parts the whole
  // picture follows into `spare` without anything waiting for it, and check() compares it.
  Texture spare;
  bool full = false;    // `stage` has had a whole picture
  bool pending = false; // `spare` is on its way
  uint64_t taken = 0;   // the time of the picture in it
  unsigned missed = 0;
  // When the running encode began, 0 when none runs. A capture meanwhile costs the card a copy
  // that waits behind it. Pictures that go as tiles never reach the encoder, so they never wait.
  std::atomic<uint64_t> coding{0};
  bool waiting(uint64_t now, uint64_t interval) const {
    uint64_t since = coding.load(std::memory_order_relaxed);
    return since && now - since < 2 * interval;
  }
  std::vector<Texture> reel;
  std::unique_ptr<Encoder> encoder;
  std::unique_ptr<D3d12> d3d12;
  std::unique_ptr<Software> software;
  bool nvenc = false; // which of the two this GPU takes
  bool av1 = false; // it takes AV1 too: an NVIDIA GPU from the 40 series on
  bool refused = false; // an NVIDIA GPU did, which may change (again.h)
  std::string said; // the choice, and what an NVIDIA GPU said against it, for the log
  bool processor = false; // no GPU here codes anything. One that fails later never comes to this
  Texture texture(unsigned width, unsigned height, const uint8_t *data = nullptr,
                  bool read = false) {
    D3D11_TEXTURE2D_DESC desc = {};
    desc.Width = width;
    desc.Height = height;
    desc.ArraySize = desc.MipLevels = 1;
    desc.SampleDesc.Count = 1;
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.Usage = read ? D3D11_USAGE_STAGING : D3D11_USAGE_DEFAULT;
    desc.CPUAccessFlags = read ? D3D11_CPU_ACCESS_READ : 0;
    desc.BindFlags = read ? 0 : D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET;
    if (!read && !nvenc && !processor) desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;
    D3D11_SUBRESOURCE_DATA init = {data, width * 4, 0};
    Texture t;
    ok(device->CreateTexture2D(&desc, data ? &init : nullptr, &t));
    return t;
  }
  // Whether an NVIDIA GPU really takes HEVC (or AV1), whatever it says of itself.
  static bool codes(ID3D11Device *device, bool av1 = false) noexcept try {
    D3D11_TEXTURE2D_DESC desc{1920, 1080, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                              D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, 0, 0};
    Texture picture;
    ok(device->CreateTexture2D(&desc, nullptr, &picture));
    Encoder().open(device, picture.Get(), desc.Width, desc.Height, av1, 10000000, 60);
    return true;
  } catch (const std::exception &) { return false; }
  // For `--ask-nvidia`: whether one of them encodes HEVC by now.
  static bool nvidia() {
    std::string why;
    ComPtr<IDXGIFactory1> factory;
    ok(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
    ComPtr<IDXGIAdapter1> adapter;
    for (UINT i = 0; SUCCEEDED(factory->EnumAdapters1(i, adapter.ReleaseAndGetAddressOf())); ++i) {
      DXGI_ADAPTER_DESC1 desc{};
      ComPtr<ID3D11Device> device;
      if (SUCCEEDED(adapter->GetDesc1(&desc)) && desc.VendorId == 0x10de &&
          SUCCEEDED(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                      nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, nullptr)) &&
          (Encoder::ask(device.Get(), why) == Encoder::Can || codes(device.Get())))
        return true;
    }
    return false;
  }
  Display(bool playback, unsigned height, unsigned index, bool deferred = false) {
    ComPtr<IDXGIFactory1> factory;
    ok(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
    ComPtr<IDXGIAdapter1> adapter;
    std::vector<ComPtr<IDXGIAdapter1>> others;
    ComPtr<IDXGIAdapter1> drawn; // by the processor: Windows' own adapter for computers without a GPU
    const bool plain = getenv("LAMINAR_NO_HARDWARE"); // the processor encodes, although there is one
    DXGI_ADAPTER_DESC1 desc{};
    auto open = [&] {
      ok(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
                           D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &device,
                           nullptr, &context));
    };
    for (UINT i = 0; !nvenc; ++i) {
      auto rc = factory->EnumAdapters1(i, adapter.ReleaseAndGetAddressOf());
      if (rc == DXGI_ERROR_NOT_FOUND)
        break;
      ok(rc);
      ok(adapter->GetDesc1(&desc));
      if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) {
        drawn = adapter;
        continue;
      }
      if (plain) {
        others.push_back(adapter);
        continue;
      }
      if (desc.VendorId == 0x10de) {
        open();
        std::string why;
        auto answer = Encoder::ask(device.Get(), why, &av1);
        nvenc = answer == Encoder::Can || answer == Encoder::Unsure || codes(device.Get());
        // Without a list, only if it opens. Else sessions use HEVC until the next start.
        av1 = nvenc && (answer == Encoder::Can ? av1 : codes(device.Get(), true));
        if (!why.empty()) said += "; " + why;
        refused |= answer == Encoder::Refuses;
      }
      others.push_back(adapter);
    }
    if (nvenc) refused = false;
    // Just after the start such an answer counts for nothing: the host ends, and is started again.
    if (refused && GetTickCount64() < 180000)
      throw std::runtime_error("The NVIDIA card doesn't encode yet");
    // An NVIDIA GPU takes NVENC, also when that fails for a while. Only without one that can,
    // the first GPU that codes HEVC through D3D12.
    bool found = nvenc;
    for (size_t i = 0; !found && !plain && i < others.size(); ++i) try {
      adapter = others[i];
      ok(adapter->GetDesc1(&desc));
      open();
      D3d12(device.Get(), texture(1920, 1080).Get(), 1920, 1080);
      found = true;
    } catch (const std::exception &e) {
      fprintf(stderr, "No encoder on %ls: %s\n", desc.Description, e.what());
    }
    if (!found) {
      // Just after the start its driver may still be on its way: then the host ends, and is started again.
      if (!plain && GetTickCount64() < 180000)
        throw std::runtime_error("No GPU here codes HEVC through NVENC or D3D12 yet");
      processor = true;
      WindowsH264(256, 256); // or the host ends with what to add
      adapter = others.empty() ? drawn : others[0]; // the screen still comes from a GPU, if there is one
      if (!adapter)
        throw std::runtime_error("Windows has no graphics adapter here");
      ok(adapter->GetDesc1(&desc));
      open();
      live_processor();
    }
    said = std::string(nvenc ? "NVENC" : processor ? "the processor, with the screen" : "D3D12") + " on " +
           device_adapter_name(device.Get()) + (nvenc && !av1 ? ", without AV1" : "") + said;
    if (deferred)
      return; // The client chooses the virtual monitor after pairing.
    if (playback) {
      h = height;
      w = h * 16 / 9;
    } else {
      ComPtr<IDXGIOutput> screen;
      ok(adapter->EnumOutputs(index, &screen));
      ok(screen.As(&output));
      DXGI_OUTPUT_DESC d = {};
      ok(output->GetDesc(&d));
      if (!d.AttachedToDesktop || d.Rotation != DXGI_MODE_ROTATION_IDENTITY)
        throw std::runtime_error("Select an active landscape output");
      w = d.DesktopCoordinates.right - d.DesktopCoordinates.left;
      h = d.DesktopCoordinates.bottom - d.DesktopCoordinates.top;
    }
    note("%s %ux%u\n", playback ? "GPU replay" : "DXGI", w, h);
    frame = texture(w, h);
    stage = texture(w, h, nullptr, true);
  }
  void load() {
    std::ifstream file("reel.bin", std::ios::binary);
    std::vector<uint8_t> pixels(1920 * 1080 * 4);
    for (unsigned i = 0; i < 360; i++) {
      uint32_t header[5];
      if (!file.read((char *)header, 20) || header[3] != 5 || header[4] > pixels.size() + 65536)
        throw std::runtime_error("Invalid reel");
      std::vector<uint8_t> data(header[4]);
      if (!file.read((char *)data.data(), data.size()) ||
          !live_unpack(data.data(), data.size(), pixels.data()))
        throw std::runtime_error("Invalid picture");
      reel.push_back(texture(1920, 1080, pixels.data()));
    }
  }
  void resize(ID3D11Texture2D *src, ID3D11Texture2D *dst, unsigned width, unsigned height) {
    if (!vs) {
      const char *shader = R"(
     Texture2D image; SamplerState linearSampler;
     struct V{float4 pos:SV_POSITION;float2 uv:TEXCOORD;};
     V vertex(uint id:SV_VertexID){
      V v; v.uv=float2((id<<1)&2,id&2);
      v.pos=float4(v.uv*float2(2,-2)+float2(-1,1),0,1);return v;
     }
     float4 pixel(V v):SV_TARGET{return image.Sample(linearSampler,v.uv);}
   )";
      ComPtr<ID3DBlob> code;
      ok(D3DCompile(shader, strlen(shader), nullptr, nullptr, nullptr, "vertex", "vs_5_0", 0, 0,
                    &code, nullptr));
      ok(device->CreateVertexShader(code->GetBufferPointer(), code->GetBufferSize(), nullptr,
                                    &vs));
      ok(D3DCompile(shader, strlen(shader), nullptr, nullptr, nullptr, "pixel", "ps_5_0", 0, 0,
                    code.ReleaseAndGetAddressOf(), nullptr));
      ok(device->CreatePixelShader(code->GetBufferPointer(), code->GetBufferSize(), nullptr,
                                   &ps));
      D3D11_SAMPLER_DESC sd = {};
      sd.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
      sd.AddressU = sd.AddressV = sd.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
      ok(device->CreateSamplerState(&sd, &sampler));
    }
    ComPtr<ID3D11RenderTargetView> target;
    ok(device->CreateRenderTargetView(dst, nullptr, &target));
    ComPtr<ID3D11ShaderResourceView> view;
    ok(device->CreateShaderResourceView(src, nullptr, &view));
    D3D11_VIEWPORT port = {0, 0, float(width), float(height), 0, 1};
    context->RSSetViewports(1, &port);
    context->OMSetRenderTargets(1, target.GetAddressOf(), nullptr);
    context->VSSetShader(vs.Get(), nullptr, 0);
    context->PSSetShader(ps.Get(), nullptr, 0);
    context->PSSetSamplers(0, 1, sampler.GetAddressOf());
    context->PSSetShaderResources(0, 1, view.GetAddressOf());
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->Draw(3, 0);
    context->ClearState();
  }
  // True when the engine found the picture different from the last.
  bool submit(Live *live, uint64_t time, int tick, bool warm = false) {
    if (tick >= 0) {
      if (h == 1080)
        context->CopyResource(frame.Get(), reel.at(tick).Get());
      else
        resize(reel.at(tick).Get(), frame.Get(), w, h);
    }
    // A resting card takes 3 to 6 ms to hand over a whole 3440x1440 picture and 0.1 to 0.5 for a
    // small part. Half a picture costs about as much as all of it. A picture that the last check
    // didn't come in time for goes whole, so a wrong patch never outlives the next picture.
    uint64_t area = 0;
    for (const auto &b : changed)
      area += uint64_t(b.right - b.left) * (b.bottom - b.top);
    const bool part = full && !pending && area && area * 2 < uint64_t(w) * h;
    if (part)
      for (const auto &b : changed)
        context->CopySubresourceRegion(stage.Get(), 0, b.left, b.top, 0, frame.Get(), 0, &b);
    else
      context->CopyResource(stage.Get(), frame.Get());
    full = true;
    changed.clear();
    bool changed = compare(live, time, tick != -1 && !warm ? 5 : 0, true);
    if ((pending = part)) {
      taken = time;
      if (!spare)
        spare = texture(w, h, nullptr, true);
      context->CopyResource(spare.Get(), frame.Get());
      context->Flush();
    }
    return changed;
  }
  // Once the whole picture is here: send what the list of changes missed.
  // It keeps the picture's own time: the engine reads the source's rate from the gaps.
  void check(Live *live) {
    if (!pending)
      return;
    D3D11_MAPPED_SUBRESOURCE map = {};
    auto ready = context->Map(spare.Get(), 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, &map);
    if (ready == DXGI_ERROR_WAS_STILL_DRAWING)
      return;
    ok(ready);
    context->Unmap(spare.Get(), 0);
    pending = false;
    stage.Swap(spare);
    if (compare(live, taken, 0, false) && (++missed == 1 || missed % 100 == 0))
      fprintf(stderr, "Capture: Windows' list of changes was incomplete, %u so far\n", missed);
  }
  // Hand the engine what `stage` holds. True if it differs from the picture before.
  bool compare(Live *live, uint64_t time, unsigned scene, bool fresh) {
    D3D11_MAPPED_SUBRESOURCE map = {};
    ok(context->Map(stage.Get(), 0, D3D11_MAP_READ, 0, &map));
    // The picture is drawn now (the map waited for it): convert its colours
    // on the GPU while the engine compares it. An error here starts a new
    // encoder at the next encode, as one there does.
    if (fresh && !nvenc && d3d12) try {
      d3d12->convertNow();
    } catch (const std::exception &err) {
      fprintf(stderr, "Encoder: %s, starting a new one\n", err.what());
      d3d12.reset();
    }
    int rc = live_frame(live, (uint8_t *)map.pData, map.RowPitch, time, scene);
    context->Unmap(stage.Get(), 0);
    if (restarts) {
      live_event(live, 1);
      restarts = 0;
    }
    if (rc < 0)
      throw std::runtime_error("frame submission");
    return rc > 1;
  }
  void prepare(unsigned width, unsigned height, bool av1, unsigned bps, unsigned fps) {
    scaled = texture(width, height);
    encoder = std::make_unique<Encoder>();
    encoder->open(device.Get(), scaled.Get(), width, height, av1, bps, fps);
  }
  static size_t encode(void *ptr, unsigned width, unsigned height, bool av1,
                       const VideoSettings *options, uint8_t *dst,
                       size_t capacity, uint8_t *qp) noexcept {
    auto &d = *static_cast<Display *>(ptr);
    d.coding.store(live_clock(), std::memory_order_relaxed);
    struct Done { std::atomic<uint64_t> &c; ~Done() { c.store(0, std::memory_order_relaxed); } } done{d.coding};
    // An encoder error costs one keyframe from a new encoder, not the session.
    for (int attempt = 0; attempt < 2; ++attempt) try {
      auto &e = d.encoder;
      const auto &s = *options;
      if (d.processor) { // `stage` holds the picture that the engine compared
        if (!d.software || d.software->w != width || d.software->h != height)
          d.software = std::make_unique<WindowsH264>(width, height);
        D3D11_MAPPED_SUBRESOURCE map = {};
        ok(d.context->Map(d.stage.Get(), 0, D3D11_MAP_READ, 0, &map));
        struct Unmap { Display &d; ~Unmap() { d.context->Unmap(d.stage.Get(), 0); } } unmap{d};
        return d.software->encode((const uint8_t *)map.pData, map.RowPitch, d.w, s, dst, capacity, qp);
      }
      if (!d.nvenc) { // submit() waited for the picture
        if (!d.d3d12 || d.d3d12->w != width || d.d3d12->h != height)
          d.d3d12 = std::make_unique<D3d12>(d.device.Get(), d.frame.Get(), width, height);
        return d.d3d12->encode(s, dst, capacity, qp);
      }
      if (!e || e->av1 != av1 || e->init.encodeWidth != width || e->init.encodeHeight != height)
        d.prepare(width, height, av1, s.bps, s.hz);
      if (d.w == width && d.h == height) {
        d.context->CopyResource(d.scaled.Get(), d.frame.Get());
      } else {
        D3D11_BOX interior{0, 0, 0, width, height, 1};
        d.context->CopySubresourceRegion(d.scaled.Get(), 0, 0, 0, 0, d.frame.Get(), 0, &interior);
      }
      return e->encode(s, dst, capacity, qp);
    } catch (const std::exception &err) {
      fprintf(stderr, "Encoder: %s%s\n", err.what(), attempt ? "" : ", starting a new one");
      d.encoder.reset();
      d.d3d12.reset();
      d.software.reset();
      ++d.restarts;
    }
    return 0;
  }
};
