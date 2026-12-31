#include <algorithm>
#include <dlfcn.h>
#include "../windows/encoder.h"
#include <filesystem>
#include <fstream>
#include <sys/sysinfo.h>
#include <unistd.h>
#include "openh264.h"
#if __has_include(<va/va_enc_hevc.h>)
#include "vaapi.h"
#include "vaapi264.h"
#else
struct Vaapi {
  unsigned w = 0, h = 0;
  Vaapi(unsigned, unsigned) { throw std::runtime_error("Built without libva headers"); }
  size_t encode(const uint8_t *, size_t, const VideoSettings &, uint8_t *, size_t, uint8_t *) { return 0; }
};
struct Vaapi264 final : Software {
  Vaapi264(unsigned w, unsigned h) : Software(w, h, true) { throw std::runtime_error("Built without libva headers"); }
  size_t picture(bool, int, uint64_t, uint8_t *, size_t) override { return 0; }
};
#endif

// Driver ABI only, no toolkit. One serial owner, one primary context.
// Loaded at run time: without an NVIDIA driver the picture goes to VA-API.
extern "C" {
int cuInit(unsigned);
int cuDevicePrimaryCtxRetain(void **, int);
int cuDevicePrimaryCtxRelease_v2(int);
int cuCtxSetCurrent(void *);
int cuMemAlloc_v2(uintptr_t *, size_t);
int cuMemFree_v2(uintptr_t);
int cuMemHostRegister_v2(void *, size_t, unsigned);
int cuMemHostUnregister(void *);
int cuMemcpyHtoDAsync_v2(uintptr_t, const void *, size_t, void *);
int cuStreamSynchronize(void *);
int cuMemcpyHtoD_v2(uintptr_t, const void *, size_t);
int cuDeviceGetName(char *, int, int);
}
static void *cuda = dlopen("libcuda.so.1", RTLD_NOW);
#define CU(name) reinterpret_cast<decltype(&name)>(dlsym(cuda, #name))

struct Video {
  void *context = nullptr;
  uintptr_t device = 0;
  std::unique_ptr<Encoder> encoder;
  std::unique_ptr<Vaapi> vaapi; // when there is no context
  std::unique_ptr<Software> software;
  // Found at the start of the host: no graphics card here encodes. One that fails later never comes to this.
  static inline bool processor = false;
  static inline std::string said; // the choice at the start, for the log
  static inline bool h264 = false; // Found then too: a GPU that encodes, but not HEVC
  static bool booting() {
    struct sysinfo now{};
    return !sysinfo(&now) && now.uptime < 180;
  }
  // Why the processor must not take over: a card here should encode, and doesn't yet.
  // Such a host ends, and its supervisor starts it again. Empty if nothing speaks against it.
  // `says`: what the NVIDIA card's driver answered.
  static std::string card(Encoder::Answer says) {
    namespace fs = std::filesystem;
    std::error_code none;
    auto word = [](const fs::path &p) {
      std::string s;
      std::ifstream(p) >> s;
      return s;
    };
    const bool never = says == Encoder::Refuses || says == Encoder::Without;
    for (auto &d : fs::directory_iterator("/sys/bus/pci/devices", none)) {
      auto vendor = word(d.path() / "vendor");
      if (word(d.path() / "class").rfind("0x03", 0) || (vendor != "0x10de" && vendor != "0x1002" && vendor != "0x8086")) continue;
      auto driver = fs::read_symlink(d.path() / "driver", none).filename().string();
      if (driver == "nvidia" && !never) return "The NVIDIA driver isn’t responding. Restart this computer. If that doesn’t help, update the driver";
      if (driver.empty() && booting()) return "A graphics card's driver isn't loaded yet";
    }
    for (auto &d : fs::directory_iterator("/dev/dri", none)) {
      auto name = d.path().filename().string();
      auto vendor = word("/sys/class/drm/" + name + "/device/vendor");
      if (!name.rfind("renderD", 0) && (vendor == "0x1002" || vendor == "0x8086") && access(d.path().c_str(), R_OK | W_OK))
        return "No access to the graphics card " + d.path().string() + ": add this user to its group, usually render";
    }
    return {};
  }
  XImage *image = nullptr;
  std::vector<uint32_t> scaled;
  bool pending = false, uploaded = false;
  // Encoder restarts since the last picture, for the session log.
  int restarts = 0;
  bool nvidia(unsigned w, unsigned h) {
    if (!cuda || CU(cuInit)(0)) return false;
    char name[128]{};
    if (CU(cuDeviceGetName) && !CU(cuDeviceGetName)(name, sizeof name - 1, 0)) nvenc_card = name;
    return !CU(cuDevicePrimaryCtxRetain)(&context, 0) && !CU(cuCtxSetCurrent)(context) &&
           !CU(cuMemAlloc_v2)(&device, size_t(w) * h * 4);
  }
  bool setup(unsigned w, unsigned h) try {
    if (nvidia(w, h)) return true;
    if (context) return false;
    if (!processor && !h264) vaapi = std::make_unique<Vaapi>(w & ~1, h & ~1);
    return true;
  } catch (const std::exception &err) {
    fprintf(stderr, "Encoder: %s\n", err.what());
    return false;
  }
  // Whether this NVIDIA GPU encodes AV1 (1), or only HEVC (0) as before the 40 series. No answer
  // (-1) if it encodes neither: no card, or its driver is not ready.
  static int av1() {
    Video v;
    VideoSettings s{};
    s.hz = 60, s.bps = 1000000;
    if (v.nvidia(256, 256))
      for (int av1 : {1, 0}) try {
        v.prepare(256, 256, av1, s);
        return av1;
      } catch (const std::exception &) {}
    return -1;
  }
  static Encoder::Answer ask(std::string &why) {
    Video v;
    return v.nvidia(256, 256) ? Encoder::ask(v.context, why) : Encoder::Unsure;
  }
  static bool can() {
    std::string why;
    return ask(why) == Encoder::Can;
  }
  // Whether the chip really codes H.264: a key picture and one after it. Throws if not.
  static void chip() {
    Vaapi264 chip(256, 256);
    std::vector<uint8_t> gray(256 * 256 * 4, 128), out(1 << 20);
    VideoSettings s{};
    s.hz = 60, s.bps = 4000000, s.max_qp = 51;
    uint8_t qp;
    for (int i = 0; i < 2; ++i, s.pts += 16666667) chip.encode(gray.data(), 1024, 256, s, out.data(), out.size(), &qp);
  }
  bool wait() {
    if (!pending) return true;
    pending = false;
    return !CU(cuStreamSynchronize)(nullptr);
  }
  // Overlap DMA with damage comparison and the source snapshot. Both
  // consumers only read this image until the next XShmGetImage.
  bool submit(bool async) {
    uploaded = false;
    if (!async || ((image->width | image->height) & 1)) return true;
    auto bytes = size_t(image->bytes_per_line) * image->height;
    if (CU(cuMemcpyHtoDAsync_v2)(device, image->data, bytes, nullptr)) return false;
    uploaded = pending = true;
    return true;
  }
  ~Video() {
    encoder.reset();
    if (device) CU(cuMemFree_v2)(device);
    if (context) CU(cuDevicePrimaryCtxRelease_v2)(0);
  }
  void prepare(unsigned w, unsigned h, bool av1, const VideoSettings &s) {
    // Open first. Closing the only session takes the driver 240 ms, with
    // another open 9 ms.
    auto next = std::make_unique<Encoder>();
    next->open(context, reinterpret_cast<void *>(device), w, h, av1, s.bps, s.hz);
    encoder = std::move(next);
  }
  // Preserve the registered device surface between successive encodes.
  size_t encode(unsigned w, unsigned h, bool av1, const VideoSettings &s, uint8_t *dst, size_t capacity,
                uint8_t *qp) noexcept {
    // The engine codes on a thread of its own while the session thread takes
    // input (engine beside.rs): CUDA's context is current per thread.
    if (context) CU(cuCtxSetCurrent)(context);
    // An encoder error costs one keyframe from a new encoder, not the session.
    for (int attempt = 0; attempt < 2; ++attempt) try {
      if (!wait() || w > unsigned(image->width) || h > unsigned(image->height))
        throw std::runtime_error("CUDA surface");
      if (processor || h264) {
        if (!software || software->w != w || software->h != h) {
          software.reset();
          // Not at this size, or not any more: the processor takes over until the size changes.
          if (h264 && !attempt) software = std::make_unique<Vaapi264>(w, h);
          else software = std::make_unique<OpenH264>(w, h);
        }
        return software->encode((uint8_t *)image->data, image->bytes_per_line, image->width, s, dst, capacity, qp);
      }
      if (!context) {
        if (!vaapi || vaapi->w != w || vaapi->h != h) vaapi = std::make_unique<Vaapi>(w, h);
        return vaapi->encode((uint8_t *)image->data, image->bytes_per_line, s, dst, capacity, qp);
      }
      if (!encoder || encoder->av1 != av1 || encoder->init.encodeWidth != w ||
          encoder->init.encodeHeight != h)
        prepare(w, h, av1, s);
      auto pixels = reinterpret_cast<uint32_t *>(image->data);
      unsigned iw = image->width, ih = image->height;
      if (iw != w || ih != h) {
        scaled.resize(w * h);
        for (unsigned y = 0; y < h; ++y)
          std::copy_n(pixels + y * iw, w, scaled.data() + y * w);
        pixels = scaled.data();
      }
      if (!uploaded && CU(cuMemcpyHtoD_v2)(device, pixels, w * h * 4))
        throw std::runtime_error("CUDA upload");
      uploaded = true;
      return encoder->encode(s, dst, capacity, qp);
    } catch (const std::exception &err) {
      fprintf(stderr, "Encoder: %s%s\n", err.what(), attempt ? "" : ", starting a new one");
      encoder.reset();
      vaapi.reset();
      software.reset();
      ++restarts;
    }
    return 0;
  }
};
