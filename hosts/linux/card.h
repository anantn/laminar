#pragma once
#include "note.h"
#include "place.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <dlfcn.h>
#include <initializer_list>
#include <thread>
#include <vector>

// Reads the screen through OpenGL, where NVIDIA's driver draws it. For XShmGetImage
// that driver fetches a picture in pieces of 256 KB, and beside a game that fills the
// card it sleeps a millisecond after each: 63 ms for 2560x1440 (RTX 2080 SUPER, driver
// 580). The card's copy engine fetches it in one go, beside the game's work: 1.1 ms.
// Everything here belongs to the capture's thread and its connection.
class Card {
  static inline void *lib = nullptr;
  Display *d = nullptr;
  void *context = nullptr;
  unsigned w = 0, h = 0;
  const uint32_t *memory = nullptr;
  std::chrono::nanoseconds usual{}; // how long a whole picture took lately
  // The last pictures on the card itself, and which squares of 64 dots differ between them.
  unsigned pictures[2]{}, frames[2]{};
  const uint32_t *marks = nullptr;
  int turn = 0;                     // the one to fill next. The other is the last published, if kept
  bool kept = false;
  int slow = 0;                     // looks in a row that took too long
  std::chrono::steady_clock::time_point pause{};
  std::chrono::nanoseconds longer = std::chrono::seconds(2);

  template <class F> static F *call(const char *name) {
    auto p = dlsym(lib, name);
    if (!p) p = reinterpret_cast<void *(*)(const char *)>(dlsym(lib, "glXGetProcAddressARB"))(name);
    return reinterpret_cast<F *>(p);
  }
#define GL(name, ...) ([] { static auto p = call<__VA_ARGS__>(#name); return p; }())
  Bool current(XID drawable, void *c) { return GL(glXMakeContextCurrent, Bool(Display *, XID, XID, void *))(d, drawable, drawable, c); }

public:
#ifdef CARD_TEST
  static inline std::atomic<bool> off = false, stuck = false; // as another driver's screen; shows an old picture for ever
  std::vector<uint32_t> old;
  static inline std::atomic<unsigned> looks = 0; // compared on the card
  static inline std::atomic<bool> plain = false; // never compared there
#endif
  // False where another driver draws the screen. There XShmGetImage stays.
  bool open(Display *display, unsigned width, unsigned height) {
    int major, event, error;
#ifdef CARD_TEST
    if (off) return false;
#endif
    if (!lib) lib = dlopen("libGL.so.1", RTLD_NOW);
    if (!lib || !dlsym(lib, "glXGetProcAddressARB") || !XQueryExtension(display, "NV-GLX", &major, &event, &error)) return false;
    // OpenGL 4.4, for the buffer that stays mapped (glXGetProcAddress names functions that aren't there).
    if (!GL(glBufferStorage, void(unsigned, long, const void *, unsigned)) || !GL(glXMakeContextCurrent, Bool(Display *, XID, XID, void *))) return false;
    d = display, w = width, h = height;
    int n = 0, visual = XVisualIDFromVisual(DefaultVisual(d, DefaultScreen(d)));
    auto configs = GL(glXGetFBConfigs, void **(Display *, int, int *))(d, DefaultScreen(d), &n);
    void *config = nullptr;
    for (int twice : {0, 1}) // one buffer rather than two
      for (int i = 0; i < n && !config; ++i) {
        int id = 0, two = 0;
        auto get = GL(glXGetFBConfigAttrib, int(Display *, void *, int, int *));
        get(d, configs[i], 0x800B /* visual */, &id), get(d, configs[i], 5 /* double buffer */, &two);
        if (id == visual && two == twice) config = configs[i];
      }
    if (configs) XFree(configs);
    if (config) context = GL(glXCreateNewContext, void *(Display *, void *, int, void *, Bool))(d, config, 0x8014 /* RGBA */, nullptr, True);
    if (!context || !current(DefaultRootWindow(d), context)) return false;
    // The buffer stays bound and mapped. The processor reads it, so it is in main memory.
    unsigned buffer;
    GL(glGenBuffers, void(int, unsigned *))(1, &buffer);
    GL(glBindBuffer, void(unsigned, unsigned))(0x88EB /* pixel pack */, buffer);
    constexpr unsigned read = 0x1 | 0x40 | 0x80; // read, persistent, coherent
    long bytes = long(w) * h * 4 * 2;            // a whole picture, and then a part of one
    GL(glBufferStorage, void(unsigned, long, const void *, unsigned))(0x88EB, bytes, nullptr, read | 0x200 /* client storage */);
    memory = static_cast<uint32_t *>(GL(glMapBufferRange, void *(unsigned, long, long, unsigned))(0x88EB, 0, bytes, read));
    GL(glReadBuffer, void(unsigned))(0x0404 /* front */);
    if (GL(glGetError, unsigned())()) memory = nullptr;
    if (memory && !comparing()) marks = nullptr, note("The card can't compare pictures here\n");
    return memory;
  }
  void close() {
    if (context) current(0, nullptr), GL(glXDestroyContext, void(Display *, void *))(d, context);
    context = nullptr, memory = nullptr, marks = nullptr, kept = false;
  }
  ~Card() { close(); }
  explicit operator bool() const { return memory; }

  // The screen's rows from y on, or null. OpenGL counts from the bottom, so the next row is
  // w dots before. A whole picture stays as it is until the next whole one.
  const uint32_t *read(unsigned y, unsigned rows) {
    if (!memory) return nullptr;
#ifdef CARD_TEST
    if (stuck && old.empty()) {
      stuck = false;
      auto top = read(0, h);
      stuck = true;
      old.assign(top - size_t(h - 1) * w, top + w);
    }
    if (stuck) return &old[size_t(h - 1 - y) * w];
#endif
    size_t at = rows < h ? size_t(w) * h : 0;
    bind(0x8CA8 /* read */, 0);
    GL(glReadPixels, void(int, int, int, int, unsigned, unsigned, void *))(place.x, place.below + h - y - rows, w, rows, 0x80E1 /* BGRA */, 0x1401 /* bytes */, reinterpret_cast<void *>(at * 4));
    auto done = GL(glFenceSync, void *(unsigned, unsigned))(0x9117 /* all commands */, 0);
    // The driver waits with a busy core, so sleep for most of the time that a whole picture usually takes.
    auto start = std::chrono::steady_clock::now();
    if (rows == h) GL(glFlush, void())(), std::this_thread::sleep_for(usual * 3 / 4);
    auto how = GL(glClientWaitSync, unsigned(void *, unsigned, uint64_t))(done, 1 /* flush */, 1'000'000'000);
    GL(glDeleteSync, void(void *))(done);
    // One slow picture must not make those after it late: it rises slowly and falls at once.
    if (rows == h) usual = how == 0x911A ? usual / 2 : std::min<std::chrono::nanoseconds>(std::chrono::steady_clock::now() - start, usual * 9 / 8 + std::chrono::microseconds(50));
    if (how != 0x911A && how != 0x911C) return nullptr; // neither done already nor in time
    return memory + at + size_t(rows - 1) * w;
  }

  // Whether to look() rather than read all of the screen: the card can, and isn't too busy for it.
  bool quick() const {
#ifdef CARD_TEST
    if (plain) return false;
#endif
    return marks && std::chrono::steady_clock::now() > pause;
  }
  // The screen's rows from y on, or null. The whole screen stays on the card, where it is compared
  // with the picture kept before. While nothing but a letter changes that takes a fraction of the
  // time that fetching all of it does (the Linux PC with its card at rest: 6 ms).
  const uint32_t *look(unsigned y, unsigned rows) {
    auto start = std::chrono::steady_clock::now();
    unsigned from = 0;
    auto at = place;
#ifdef CARD_TEST
    if (stuck) from = frames[!turn], at = {};
    looks += kept;
#endif
    bind(0x8CA8, from), bind(0x8CA9 /* draw */, frames[turn]);
    GL(glBlitFramebuffer, void(int, int, int, int, int, int, int, int, unsigned, unsigned))(at.x, at.below, at.x + w, at.below + h, 0, 0, w, h, 0x4000 /* colour */, 0x2600 /* nearest */);
    if (kept) {
      unsigned zero = 0;
      GL(glClearBufferData, void(unsigned, unsigned, unsigned, unsigned, const void *))(0x90D2 /* storage */, 0x8236 /* R32UI */, 0x8D94, 0x1405, &zero);
      for (int i : {0, 1}) GL(glBindImageTexture, void(unsigned, unsigned, int, unsigned char, int, unsigned, unsigned))(i, pictures[i ? !turn : turn], 0, 0, 0, 0x88B8 /* read */, 0x8236);
      GL(glDispatchCompute, void(unsigned, unsigned, unsigned))((w + 7) / 8, (h + 7) / 8, 1);
      GL(glMemoryBarrier, void(unsigned))(0x200 /* buffer update */);
      GL(glCopyBufferSubData, void(unsigned, unsigned, long, long, long))(0x90D2, 0x8F37 /* copy write */, 0, 0, squares() * 4);
    }
    bind(0x8CA8, frames[turn]);
    fetch(0, y, w, rows, whole());
    bool good = done();
    auto took = std::chrono::steady_clock::now() - start;
    // Beside a game that fills the card its turn comes late: 14 ms.
    if (took < std::max<std::chrono::nanoseconds>(std::chrono::milliseconds(3), usual * 3 / 4)) {
      if (slow > -200) --slow;
      if (slow == -200) longer = std::chrono::seconds(2);
    } else if (slow = std::max(slow, 0) + 1; slow >= 2) {
      slow = 0, pause = start + longer, longer = std::min<std::chrono::nanoseconds>(longer * 2, std::chrono::minutes(1));
    }
    return good ? memory + whole() + size_t(rows - 1) * w : nullptr;
  }
  // After look(), until the next: the squares, from the top left, that differ from the picture kept
  // before, or null without one.
  const uint32_t *changed() const { return kept ? marks : nullptr; }
  // All of that picture, as read() gives it.
  const uint32_t *all() {
    bind(0x8CA8, frames[turn]); // a reading of the screen itself can have come between
    fetch(0, 0, w, h, 0);
    return done() ? memory + size_t(h - 1) * w : nullptr;
  }
  // Parts of it, one after the other: the last row of each comes first.
  struct Part { unsigned x, y, w, h; size_t at; };
  const uint32_t *parts(std::vector<Part> &list) {
    size_t at = whole();
    bind(0x8CA8, frames[turn]);
    for (auto &p : list) fetch(p.x, p.y, p.w, p.h, p.at = at), at += size_t(p.w) * p.h;
    return done() ? memory : nullptr;
  }
  // The picture looked at is the one published last. Or, if not, none on the card is.
  void keep(bool it) {
    if (it) turn = !turn;
    kept = it;
  }

private:
  size_t whole() const { return size_t(w) * h; }
  long squares() const { return long((w + 63) / 64) * ((h + 63) / 64); }
  static void bind(unsigned what, unsigned frame) { GL(glBindFramebuffer, void(unsigned, unsigned))(what, frame); }
  void fetch(unsigned x, unsigned y, unsigned n, unsigned rows, size_t at) {
    GL(glReadPixels, void(int, int, int, int, unsigned, unsigned, void *))(x, h - y - rows, n, rows, 0x80E1, 0x1401, reinterpret_cast<void *>(at * 4));
  }
  static bool done() {
    auto fence = GL(glFenceSync, void *(unsigned, unsigned))(0x9117, 0);
    auto how = GL(glClientWaitSync, unsigned(void *, unsigned, uint64_t))(fence, 1, 1'000'000'000);
    GL(glDeleteSync, void(void *))(fence);
    return how == 0x911A || how == 0x911C;
  }
  bool comparing() {
    static const char *source = R"(#version 430
layout(local_size_x = 8, local_size_y = 8) in;
layout(binding = 0, r32ui) readonly uniform uimage2D now;
layout(binding = 1, r32ui) readonly uniform uimage2D last;
layout(std430, binding = 0) writeonly buffer Marks { uint marks[]; };
void main() {
  ivec2 at = ivec2(gl_GlobalInvocationID.xy), size = imageSize(now);
  if (any(greaterThanEqual(at, size))) return;
  if (((imageLoad(now, at).r ^ imageLoad(last, at).r) & 0xffffffu) != 0u)
    marks[(size.y - 1 - at.y) / 64 * ((size.x + 63) / 64) + at.x / 64] = 1u;
})";
    int good = 0;
    auto shader = GL(glCreateShader, unsigned(unsigned))(0x91B9 /* compute */);
    GL(glShaderSource, void(unsigned, int, const char **, const int *))(shader, 1, &source, nullptr);
    GL(glCompileShader, void(unsigned))(shader);
    auto program = GL(glCreateProgram, unsigned())();
    GL(glAttachShader, void(unsigned, unsigned))(program, shader);
    GL(glLinkProgram, void(unsigned))(program);
    GL(glGetProgramiv, void(unsigned, unsigned, int *))(program, 0x8B82 /* linked */, &good);
    if (!good) return false;
    GL(glUseProgram, void(unsigned))(program);
    GL(glGenTextures, void(int, unsigned *))(2, pictures);
    GL(glGenFramebuffers, void(int, unsigned *))(2, frames);
    for (int i : {0, 1}) {
      GL(glBindTexture, void(unsigned, unsigned))(0x0DE1, pictures[i]);
      GL(glTexStorage2D, void(unsigned, int, unsigned, int, int))(0x0DE1, 1, 0x8058 /* RGBA8 */, w, h);
      bind(0x8CA9, frames[i]);
      GL(glFramebufferTexture2D, void(unsigned, unsigned, unsigned, unsigned, int))(0x8CA9, 0x8CE0, 0x0DE1, pictures[i], 0);
      good &= GL(glCheckFramebufferStatus, unsigned(unsigned))(0x8CA9) == 0x8CD5;
    }
    // Marked on the card, and then copied to where the processor reads them.
    unsigned buffers[2];
    GL(glGenBuffers, void(int, unsigned *))(2, buffers);
    GL(glBindBufferBase, void(unsigned, unsigned, unsigned))(0x90D2, 0, buffers[0]);
    GL(glBufferStorage, void(unsigned, long, const void *, unsigned))(0x90D2, squares() * 4, nullptr, 0);
    GL(glBindBuffer, void(unsigned, unsigned))(0x8F37, buffers[1]);
    GL(glBufferStorage, void(unsigned, long, const void *, unsigned))(0x8F37, squares() * 4, nullptr, 0x1 | 0x40 | 0x80 | 0x200);
    marks = static_cast<uint32_t *>(GL(glMapBufferRange, void *(unsigned, long, long, unsigned))(0x8F37, 0, squares() * 4, 0x1 | 0x40 | 0x80));
    bind(0x8CA8, 0);
    return !GL(glGetError, unsigned())() && good && marks;
  }
#undef GL
};
