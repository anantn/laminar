// Drives the D3D12 encoder by itself: no capture, window, network or change to the computer.
// encoder-test.exe VENDOR check: a few made-up pictures in stages, every call logged, with the
// messages of Windows' debug layer if it is installed. Writes checkHEIGHT.h265.
// encoder-test.exe VENDOR clips: reads NAME1080.raw and NAME1440.raw (BGRA pictures) next to it
// and writes NAME.h265 and NAME.csv for each. Pictures 60 to 62 are lost, and the rate falls to
// a third at 140. Ends by itself in 60 s.
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <filesystem>
#include <memory>
#include <thread>
#include <io.h>
#define NOMINMAX
#include <windows.h>
#include <d3d12sdklayers.h>
#include "Live.h"
#include "d3d12_encoder.h"

using Clock = std::chrono::steady_clock;
static bool failed = false;
static void expect(bool ok, const char *what) {
  printf("  %s: %s\n", ok ? "ok" : "FAILED", what);
  failed |= !ok;
}

// Hands pictures over as the host does: a shared D3D11 texture, which may be larger than what is coded.
struct Run {
  unsigned w;
  D3d12::Com<ID3D11Device> device;
  D3d12::Com<ID3D11DeviceContext> context;
  D3d12::Com<ID3D11Texture2D> picture, stage;
  std::unique_ptr<D3d12> e;
  std::vector<uint8_t> unit;
  uint8_t qp = 0;
  double ms = 0;
  Run(IDXGIAdapter1 *adapter, unsigned width, unsigned height, unsigned extra = 0) : w(width), unit(width * height * 4) {
    D3d12::check(D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context), "D3D11CreateDevice");
    D3D11_TEXTURE2D_DESC d{w + extra, height + extra, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT,
                           D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, 0, D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE};
    D3d12::check(device->CreateTexture2D(&d, nullptr, &picture), "Shared texture");
    d.Usage = D3D11_USAGE_STAGING, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ, d.BindFlags = d.MiscFlags = 0;
    D3d12::check(device->CreateTexture2D(&d, nullptr, &stage), "Staging texture");
    e = std::make_unique<D3d12>(device.Get(), picture.Get(), w, height);
  }
  size_t encode(const uint8_t *pixels, const VideoSettings &s) {
    D3D11_BOX box{0, 0, 0, w, e->h, 1};
    D3D11_MAPPED_SUBRESOURCE map;
    context->UpdateSubresource(picture.Get(), 0, &box, pixels, w * 4, 0);
    context->CopyResource(stage.Get(), picture.Get());
    D3d12::check(context->Map(stage.Get(), 0, D3D11_MAP_READ, 0, &map), "Map");
    context->Unmap(stage.Get(), 0);
    auto t = Clock::now();
    size_t n = e->encode(s, unit.data(), unit.size(), &qp);
    ms = std::chrono::duration<double, std::milli>(Clock::now() - t).count();
    return n;
  }
};

static void clip(IDXGIAdapter1 *adapter, const std::filesystem::path &path, unsigned w, unsigned h) {
  printf("%s %ux%u\n", path.string().c_str(), w, h);
  const size_t bytes = size_t(w) * h * 4, have = std::filesystem::file_size(path) / bytes;
  std::vector<uint8_t> all(have * bytes);
  FILE *in = fopen(path.string().c_str(), "rb");
  if (!have || !in || fread(all.data(), bytes, have, in) != have) throw std::runtime_error("clip");
  fclose(in);
  VideoSettings s{};
  s.hz = 60, s.max_qp = 51, s.frame_limit = 1 << 30;
  auto rate = [&](size_t bps) { s.bps = bps, s.vbv_bits = bps * 6 / 60; };

  { // One picture, coarse until nothing is left to send, then fine. Some AMD drivers keep the
    // first QP for ever, and then the fine picture is empty too.
    Run run(adapter, w, h);
    rate(1000000000);
    size_t n = 0, before = 0;
    for (unsigned g = 1; g <= 9; ++g) {
      s.generation = g, s.acked = g - 1, s.reset = g == 1, s.pts = g * 16666667ull;
      s.min_qp = s.max_qp = g > 8 ? 24 : 44;
      before = n, n = run.encode(all.data(), s);
    }
    printf("  the same picture at QP 44: %zu bytes, then at QP 24: %zu bytes\n", before, n);
    expect(n > 8 * before, "the QP asked for is the one used");
  }

  Run run(adapter, w, h);
  auto base = path;
  FILE *out = fopen(base.replace_extension("h265").string().c_str(), "wb"), *log = fopen(base.replace_extension("csv").string().c_str(), "w");
  if (!out || !log) throw std::runtime_error("output");
  const size_t bps = w > 1920 ? 30000000 : 20000000;
  rate(bps);
  s.min_qp = 26, s.max_qp = 51, s.acked = 0;
  size_t late = 0;
  auto next = Clock::now();
  for (unsigned g = 1; g <= 240; ++g) {
    const bool lost = g >= 60 && g < 63;
    if (g == 140) rate(bps / 3);
    if (g > 3 && (g < 60 || g >= 66)) s.acked = g - 3; // confirmations arrive three pictures late
    s.generation = g, s.reset = g == 1 || g == 63, s.pts = g * 16666667ull;
    size_t i = have > 1 ? (g - 1) % (2 * have - 2) : 0; // forwards, then backwards
    if (i >= have) i = 2 * have - 2 - i;
    std::this_thread::sleep_until(next += std::chrono::microseconds(16667));
    size_t n = run.encode(&all[i * bytes], s);
    if (!lost) fwrite(run.unit.data(), 1, n, out);
    if (g == 1) expect(run.unit[4] >> 1 == 32, "starts with a keyframe");
    if (g == 63) expect(run.unit[4] >> 1 == 1, "a loss continues from a confirmed picture");
    if (g > 180) late += n;
    fprintf(log, "%u,%zu,%zu,%u,%.3f,%d,%d\n", g, i, n, run.qp, run.ms, !lost, s.reset);
    fflush(out), fflush(log); // kept if a later picture hangs
  }
  fclose(out), fclose(log);
  printf("  last second %.2f of %.2f Mb/s\n", late * 8e-6, s.bps * 1e-6);
  expect(late * 8 < s.bps * 11 / 10, "the rate asked for is kept");
}

// One stage on its own device. A failure says why and leaves the next stage to run.
static void stage(IUnknown *adapter, const char *name, auto work) {
  printf("== %s\n", name);
  D3d12::Com<ID3D12Device> device; // the same one the stage gets, so its messages can be read here
  D3d12::Com<ID3D12InfoQueue> told;
  D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device));
  if (device) device.As(&told);
  try {
    work();
    printf("== %s: passed\n", name);
  } catch (const std::exception &err) {
    printf("== %s: FAILED at %s, GPU %08lx\n", name, err.what(), device ? device->GetDeviceRemovedReason() : 0);
    failed = true;
  }
  for (UINT64 i = 0; told && i < told->GetNumStoredMessages(); ++i) {
    SIZE_T n = 0;
    told->GetMessage(i, nullptr, &n);
    std::vector<uint64_t> room(n / 8 + 1);
    auto m = reinterpret_cast<D3D12_MESSAGE *>(room.data());
    if (SUCCEEDED(told->GetMessage(i, m, &n)) && m->Severity < D3D12_MESSAGE_SEVERITY_INFO) printf("  debug layer: %s\n", m->pDescription);
  }
}

static void small(IDXGIAdapter1 *adapter, unsigned w, unsigned h, unsigned count, const char *name, unsigned extra = 0) {
  std::vector<uint8_t> pixels(size_t(w) * h * 4);
  Run run(adapter, w, h, extra);
  VideoSettings s{};
  s.hz = 60, s.frame_limit = 1 << 30, s.bps = 1000000000, s.vbv_bits = s.bps / 10;
  FILE *out = name ? fopen(name, "wb") : nullptr;
  for (unsigned g = 1; g <= count; ++g) { // 5 and 6 are lost, so 7 predicts from 4
    for (size_t i = 0; i < pixels.size(); ++i) pixels[i] = i % 4 == 3 ? 255 : (i / 4 % w + i / 4 / w + g * 4) >> (i % 4) & 255;
    s.generation = g, s.acked = g < 8 ? std::min(g - 1, 4u) : g - 1, s.reset = g == 1 || g == 7, s.pts = g * 16666667ull;
    s.min_qp = s.max_qp = g % 2 ? 24 : 40;
    size_t n = run.encode(pixels.data(), s);
    printf("  picture %u: %zu bytes, type %d, QP %u, %.2f ms\n", g, n, run.unit[4] >> 1, run.qp, run.ms);
    if (out && g != 5 && g != 6) fwrite(run.unit.data(), 1, n, out);
  }
  if (out) fclose(out);
}

int main(int c, char **v) try {
  setvbuf(stdout, nullptr, _IONBF, 0);
  _dup2(_fileno(stdout), _fileno(stderr)); // one log, in order
  if (c != 3) return puts("VENDOR check|clips"), 2;
  SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
  std::thread([] { Sleep(60000), puts("stopped after 60 s"), TerminateProcess(GetCurrentProcess(), 3); }).detach();
  const unsigned vendor = strtoul(v[1], nullptr, 16);
  const bool stages = !strcmp(v[2], "check");
  if (D3d12::Com<ID3D12Debug> layer; stages) {
    HRESULT hr = D3D12GetDebugInterface(IID_PPV_ARGS(&layer));
    if (layer) layer->EnableDebugLayer();
    printf("debug layer: %s (%08lx)\n", layer ? "on" : "not installed", hr);
  }
  D3d12::Com<IDXGIFactory4> factory;
  D3d12::Com<IDXGIAdapter1> adapter;
  DXGI_ADAPTER_DESC1 d{};
  D3d12::check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)), "DXGI");
  for (unsigned i = 0; d.VendorId != vendor; ++i) {
    D3d12::check(factory->EnumAdapters1(i, adapter.ReleaseAndGetAddressOf()), "No such GPU");
    adapter->GetDesc1(&d);
  }
  printf("%ls\n", d.Description);
  if (stages) {
    D3d12::trace = true;
    auto gpu = adapter.Get();
    stage(gpu, "encoder 1080", [&] { Run(gpu, 1920, 1080); });
    stage(gpu, "one picture 1080", [&] { small(gpu, 1920, 1080, 1, nullptr); });
    stage(gpu, "ten pictures 1080", [&] { small(gpu, 1920, 1080, 10, "check1080.h265"); });
    stage(gpu, "ten pictures 1440", [&] { small(gpu, 2560, 1440, 10, "check1440.h265"); });
    stage(gpu, "a phone's size from an odd one", [&] { small(gpu, 2622, 1206, 10, "check1206.h265", 1); });
  } else for (auto &f : std::filesystem::directory_iterator(std::filesystem::absolute(v[0]).parent_path())) {
    auto name = f.path().filename().string();
    if (name.ends_with("1080.raw")) clip(adapter.Get(), f.path(), 1920, 1080);
    if (name.ends_with("1440.raw")) clip(adapter.Get(), f.path(), 2560, 1440);
  }
  puts(failed ? "FAILED" : "all ok");
  return failed;
} catch (const std::exception &err) {
  printf("stopped: %s\n", err.what());
  return 1;
}
