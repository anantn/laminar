// Keeps an NVIDIA card fast while the person at the viewer does something. In light work the card
// goes into its power saving state within seconds, and a picture then takes 6 to 11 ms to encode, not 2.
// The low-latency boost of NVIDIA's Reflex, asked for our own Direct3D device, holds it at full speed.
// That takes about 45 W more (RTX 5090), so it is off again 10 s after the last input.
// Nothing is written into the driver's settings, and it ends with this program at the latest.
#pragma once
class Boost {
  ComPtr<ID3D11Device> device;
  int (*mode)(IUnknown *, void *) = nullptr; // NvAPI_D3D_SetSleepMode
  uint64_t last = 0;
  bool on = false;
  void set(bool want) {
    if (!mode || on == want) return;
    struct {
      uint32_t version;
      uint8_t low, boost;
      uint32_t least;
      uint8_t marks, rest[31];
    } p{};
    static_assert(sizeof p == 44);
    p.version = sizeof p | 1 << 16, p.low = p.boost = want;
    const int refused = mode(device.Get(), &p);
    note("Graphics card kept fast: %s%s\n", want ? "on" : "off", refused ? ", refused" : "");
    if (refused) mode = nullptr;
    on = want;
  }
public:
  explicit Boost(const Display &d) : device(d.device) {
    if (!d.nvenc || getenv("LAMINAR_NO_BOOST")) return;
    static const auto get = [] {
      auto lib = LoadLibraryExA("nvapi64.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
      auto find = lib ? reinterpret_cast<void *(*)(unsigned)>(GetProcAddress(lib, "nvapi_QueryInterface")) : nullptr;
      auto start = find ? reinterpret_cast<int (*)()>(find(0x0150e828)) : nullptr; // NvAPI_Initialize
      return start && !start() ? find : nullptr;
    }();
    if (get) mode = reinterpret_cast<int (*)(IUnknown *, void *)>(get(0xac1ca9e0));
  }
  ~Boost() { set(false); }
  void touched(uint64_t now) { last = now, set(true); }
  void pump(uint64_t now) {
    // `now` can be from before the last input.
    if (on && now > last + 10000000000ull) set(false);
  }
};
