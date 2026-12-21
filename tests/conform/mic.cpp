// Generated tone from a viewer through the real transport into this machine's
// virtual microphone, recorded back the way an app would. Both ends run here
// on loopback. No screen, no pairing store, no real microphone, no speakers.
//   Linux: g++ -std=c++20 -Icore/live/include tests/conform/mic.cpp target/release/liblaminar_live.a -l:libpulse.so.0 -ldl -pthread
//   Windows: see tests/conform/mic.sh
#include "Live.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <thread>
#include <vector>
using Clock = std::chrono::steady_clock;
static const double step = 2 * 3.14159265358979323846 * 440 / 48000; // 440 Hz
static const auto epoch = Clock::now();
static double seconds() { return std::chrono::duration<double>(Clock::now() - epoch).count(); }

// Recorded blocks: when they arrived and their samples.
struct Heard {
  double at;
  std::vector<float> pcm;
};
static std::vector<Heard> heard;
static std::atomic<bool> finished = false, recording = false;
static const bool uses = getenv("USE");
static std::atomic<bool> app = !uses; // the recording app has its stream open

#ifdef _WIN32
#include <windows.h>
#include <wrl/client.h>
#include <stdexcept>
using Microsoft::WRL::ComPtr;
#include <mmdeviceapi.h>
#include <audioclient.h>
#include "../../hosts/windows/mic.h"
static void check(HRESULT hr, const char *what) {
  if (FAILED(hr)) {
    fprintf(stderr, "%s failed: %08lx\n", what, (unsigned long)hr);
    exit(1);
  }
}
// The cable's microphone end, never any other input.
static void record() {
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  auto input = Cable::find(eCapture);
  check(input ? S_OK : E_FAIL, "virtual microphone");
  ComPtr<IAudioClient> audio;
  ComPtr<IAudioCaptureClient> capture;
  WAVEFORMATEX format = {WAVE_FORMAT_IEEE_FLOAT, 1, 48000, 192000, 4, 32, 0};
  check(input->Activate(__uuidof(IAudioClient), CLSCTX_INPROC_SERVER, nullptr, (void **)audio.GetAddressOf()), "activate");
  WAVEFORMATEX *mix = nullptr;
  if (SUCCEEDED(audio->GetMixFormat(&mix)))
    fprintf(stderr, "input runs at %lu Hz, %u channels\n", (unsigned long)mix->nSamplesPerSec, mix->nChannels);
  check(audio->Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                          1000000, 0, &format, nullptr), "record");
  check(audio->GetService(IID_PPV_ARGS(&capture)), "record");
  recording = true;
  for (bool running = false; !finished;) {
    if (running != app) (running = app) ? check(audio->Start(), "record") : check(audio->Stop(), "stop");
    BYTE *data;
    UINT32 n;
    DWORD flags;
    while (capture->GetBuffer(&data, &n, &flags, nullptr, nullptr) == S_OK) {
      auto pcm = (const float *)data;
      heard.push_back({seconds(), flags & AUDCLNT_BUFFERFLAGS_SILENT ? std::vector<float>(n) : std::vector<float>(pcm, pcm + n)});
      capture->ReleaseBuffer(n);
    }
    Sleep(1);
  }
  audio->Stop();
}
struct Sink {
  std::unique_ptr<Cable> mic;
  bool ready() { return Cable::find() != nullptr; }
  void open() { mic = std::make_unique<Cable>(); }
  void pump(Live *l) { mic->pump(l); }
  Listeners apps;
  bool used() { return apps.on; }
};
#else
#include <unistd.h>
#include "../../hosts/linux/mic.h"
static void record() {
  recording = true;
  while (!app && !finished) std::this_thread::sleep_for(std::chrono::milliseconds(1));
  if (finished) return;
  const char *source = getenv("SOURCE") ?: "laminar_mic";
  FILE *p = popen(("exec parec --device=" + std::string(source) + " --format=float32le --rate=48000 --channels=1 --latency-msec=10 --process-time-msec=5").c_str(), "r");
  float block[240];
  while (!finished && app && fread(block, sizeof(block), 1, p) == 1) heard.push_back({seconds(), {block, block + 240}});
  pclose(p);
  record();
}
struct Sink {
  Microphone mic;
  bool ready() { return mic.ready(); }
  void open() {}
  void pump(Live *l) { mic.pump(l, live_clock()); }
  Listeners apps;
  bool used() { return apps.now(live_clock()); }
  DefaultSource source;
};
// SWITCH=1: the default source is "own" before and after a session, and ours while
// the viewer's microphone is on. It ends as if killed, with the switch on.
// SWITCH=2, right after it: the next start puts "own" back.
static int switches(const char *which) {
  auto now = [](const char *wanted, const char *when) {
    auto until = seconds() + 3;
    while (DefaultSource::now() != wanted && seconds() < until) std::this_thread::sleep_for(std::chrono::milliseconds(20));
    auto got = DefaultSource::now();
    printf("%s: %s%s\n", when, got.c_str(), got == wanted ? "" : ", FAIL");
    if (got != wanted) fflush(stdout), _Exit(1);
  };
  if (*which == '2') {
    now("laminar_mic", "after a host that was killed");
    if (!Microphone::fed(Microphone::path())) DefaultSource::putBack();
    now("own", "the next one started");
    return 0;
  }
  Sink sink;
  if (!sink.ready()) return fprintf(stderr, "no virtual microphone here\n"), 1;
  DefaultSource::choose("own");
  {
    DefaultSource quick;
    for (int i = 0; i < 41; i++) quick.follow(i % 2 == 0, "laminar_mic"); // without a pause
    quick.work = {};
    now("laminar_mic", "on and off quickly, ends on");
    quick.follow(false, ""), quick.follow(true, "laminar_mic"), quick.follow(false, "");
    quick.work = {};
    now("own", "ends off");
    if (std::ifstream(DefaultSource::file())) return puts("FAIL: its file stays"), 1;
  }
  for (int session = 0; session < 2; session++) {
    std::atomic<bool> over = false;
    std::thread host([&] {
      Settings s{};
      s.width = 320, s.height = 240, s.scale = 1;
      Live *l = live_new(1);
      live_pairing(l, [](int, const char *, unsigned) { return 1; }, 1);
      live_microphone(l, 2);
      if (live_open(l, "127.0.0.1:49898", "12345678", "", "", &s) < 1) return fprintf(stderr, "host failed\n"), _Exit(1);
      while (live_step(l) >= 0 && !over) {
        live_mic_use(l, sink.used());
        sink.source.follow(live_mic_wanted(l) == 1, sink.apps.name);
        std::this_thread::sleep_for(std::chrono::microseconds(500));
      }
      live_close(l);
      sink.source.end();
      live_free(l);
    });
    std::this_thread::sleep_for(std::chrono::milliseconds(300));
    Settings s{};
    s.width = 320, s.height = 240, s.scale = 1;
    Live *v = live_new(0);
    live_pairing(v, [](int, const char *, unsigned) { return 1; }, 1);
    if (live_open(v, "127.0.0.1:49898", "12345678", "", "", &s) < 1) return fprintf(stderr, "viewer failed\n"), 1;
    auto turn = [&](int on) {
      live_microphone(v, on);
      for (auto until = seconds() + 1; seconds() < until; std::this_thread::sleep_for(std::chrono::microseconds(500))) live_step(v);
    };
    now("own", "a session, switched off");
    turn(1), now("laminar_mic", "switched on");
    turn(0), now("own", "switched off");
    turn(1), DefaultSource::choose("other");
    turn(0), now("other", "another choice meanwhile");
    DefaultSource::choose("own");
    turn(1), now("laminar_mic", "switched on");
    if (session) fflush(stdout), _Exit(0);
    over = true;
    host.join();
    now("own", "the session is over");
    live_free(v);
  }
  return 1;
}
#endif

// PAUSE=viewer or PAUSE=host stops that side's loop for 120 ms twice a second
// while the tone plays, as on a busy computer.
static const std::string pauses = getenv("PAUSE") ? getenv("PAUSE") : "";
static void pause(const char *side, double start) {
  static double last = 0; // one side per run
  if (pauses != side || !start || seconds() < start + 0.3 || seconds() > start + 2.8 || seconds() < last + 0.5) return;
  last = seconds();
  std::this_thread::sleep_for(std::chrono::milliseconds(120));
}

// With USE=1 the recorder comes and goes while the viewer speaks all the time.
// The viewer must hear quickly of both, for it opens and closes its real
// microphone on this, and nothing may leave while nobody records.
static int listening(Live *v) {
  int spoken = 0;
  double due = seconds(), worst[2] = {};
  auto run = [&](double time, int wanted) {
    double from = seconds();
    while (seconds() < from + time) {
      if (live_step(v) < 0) return fprintf(stderr, "viewer lost\n"), exit(1), 0.;
      if (live_mic_use(v, -1) == wanted) return seconds() - from;
      for (; seconds() >= due; due += 0.01, spoken++) {
        float pcm[480];
        for (int k = 0; k < 480; k++) pcm[k] = 0.25f * sinf(((spoken * 480 + k) % 1200) * step);
        live_capture(v, pcm, 480);
      }
      std::this_thread::sleep_for(std::chrono::microseconds(500));
    }
    return -1.;
  };
  auto fail = [](const char *why) { return printf("FAIL: %s\n", why), 1; };
  if (live_mic_use(v, -1) != 0 || run(1.5, 1) >= 0) return fail("listening before any app");
  for (int round = 0; round < 4; round++) {
    app = true;
    double on = run(3, 1);
    if (on < 0) return fail("start not noticed");
    run(0.8, 9);
    app = false;
    double off = run(3, 0);
    if (off < 0) return fail("stop not noticed");
    worst[0] = std::max(worst[0], on), worst[1] = std::max(worst[1], off);
    if (run(round == 3 ? 2.5 : 0.4, 1) >= 0) return fail("our own playing counts as an app");
  }
  printf("the viewer hears of a listening app within %.0f ms, of its end within %.0f ms\n", worst[0] * 1e3, worst[1] * 1e3);
  finished = true;
  std::this_thread::sleep_for(std::chrono::milliseconds(300));
  int loud = 0;
  for (auto &h : heard) loud += std::any_of(h.pcm.begin(), h.pcm.end(), [](float x) { return std::abs(x) > 0.02f; });
  bool pass = worst[0] < 0.4 && worst[1] < 0.3 && loud > 100;
  printf("%d blocks with the voice: %s\n", loud, pass ? "PASS" : "FAIL");
  return !pass;
}

int main(int argc, char **argv) {
  const char *addr = "127.0.0.1:49899", *code = "12345678";
#ifdef _WIN32
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  timeBeginPeriod(1); // as the host does
#endif
#ifndef _WIN32
  if (auto which = getenv("SWITCH")) return switches(which);
#endif
  std::atomic<bool> up = false;
  std::atomic<double> start = 0;
  Settings hs{}, vs{};
  hs.width = vs.width = 320;
  hs.height = vs.height = 240;
  hs.scale = vs.scale = 1;
  Sink sink;
  if (!sink.ready()) return fprintf(stderr, "no virtual microphone here\n"), 1;
  std::thread host([&] {
#ifdef _WIN32
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
#endif
    Live *l = live_new(1);
    live_pairing(l, [](int, const char *, unsigned) { return 1; }, 1);
    live_microphone(l, uses ? 2 : 1);
    if (live_open(l, addr, code, "", "", &hs) < 1) return fprintf(stderr, "host failed\n"), exit(1);
    sink.open();
    up = true;
    while (!finished && live_step(l) >= 0) {
      sink.pump(l);
      if (uses) live_mic_use(l, sink.used());
      pause("host", start);
      std::this_thread::sleep_for(std::chrono::microseconds(500));
    }
    live_free(l);
  });
  std::thread recorder(record);
  Live *v = live_new(0);
  live_pairing(v, [](int, const char *, unsigned) { return 1; }, 1);
  std::this_thread::sleep_for(std::chrono::milliseconds(300));
  if (live_open(v, addr, code, "", "", &vs) < 1) return fprintf(stderr, "viewer failed\n"), 1;
  if (live_microphone(v, -1) != 1) return fprintf(stderr, "microphone not offered\n"), 1;
  while (!recording || !up) live_step(v), std::this_thread::sleep_for(std::chrono::milliseconds(1));

  if (uses) {
    int result = listening(v);
    fflush(stdout);
    _Exit(result);
  }

  // 440 Hz for 3 s, off for 1 s, on for 0.5 s, off for 0.5 s. Blocks of 10 ms,
  // each handed over when its last sample would leave a real microphone.
  start = seconds() + 0.5;
  double off1 = 0, on2 = 0, off2 = 0;
  for (int i = 0; i < 500;) {
    if (live_step(v) < 0) return fprintf(stderr, "viewer lost\n"), 1;
    pause("viewer", start);
    while (i < 500 && seconds() >= start + (i + 1) * 0.01) {
      bool on = i < 300 || (i >= 400 && i < 450);
      if (on) {
        if (i == 400) on2 = seconds();
        float pcm[480];
        for (int k = 0; k < 480; k++) pcm[k] = 0.25f * sinf((i * 480 + k) * step);
        live_capture(v, pcm, 480);
      } else if (i == 300 || i == 450) {
        live_audio_route(v, 0); // what the viewer does when the mic goes off
        (i == 300 ? off1 : off2) = seconds();
      }
      ++i;
    }
    std::this_thread::sleep_for(std::chrono::microseconds(500));
  }
  finished = true;
  recorder.join();
  host.join();
  live_free(v);

  // `mic FILE` keeps the recording: raw mono 48 kHz floats.
  if (argc > 1)
    if (FILE *f = fopen(argv[1], "wb")) {
      for (auto &h : heard) fwrite(h.pcm.data(), 4, h.pcm.size(), f);
      fclose(f);
    }
  auto peak = [](const Heard &h) {
    float p = 0;
    for (float x : h.pcm) p = std::max(p, std::abs(x));
    return p;
  };
  // Delay from the first sample spoken to the app receiving it. Tail: how long
  // sound still arrives after the switch goes off.
  double first = 0, second = 0, last1 = 0, last2 = 0;
  int gaps = 0, blocks = 0;
  double energy = 0, window = 0, tone = 0;
  size_t n = 0;
  double re = 0, im = 0;
  for (auto &h : heard) {
    bool loud = peak(h) > 0.02;
    if (loud && !first) first = h.at;
    if (loud && h.at < on2) last1 = h.at;
    if (loud && h.at > on2 && !second) second = h.at;
    if (loud && h.at > on2) last2 = h.at;
    // Opus starts in its speech mode, which codes a bare tone weakly for 0.6 s.
    if (h.at > start + 1 && h.at < start + 2.8) {
      blocks++, gaps += !loud;
      for (float x : h.pcm) {
        re += x * cos(n * step), im += x * sin(n * step);
        window += x * x;
        // Windows of 20 ms, so clock corrections (0.5% at most) can't hide the tone.
        if (++n % 960 == 0) tone += 2 * (re * re + im * im) / 960, energy += window, re = im = window = 0;
      }
    }
  }
  printf("delay %.0f ms, %.0f ms after switching on again; sound after off %.0f and %.0f ms\n", (first - start) * 1e3,
         (second - on2) * 1e3 + 10, (last1 - off1) * 1e3, (last2 - off2) * 1e3);
  printf("%d of %d recorded blocks silent mid-tone, %.0f%% of the energy is the tone\n", gaps, blocks, 100 * tone / energy);
  if (!pauses.empty()) {
    // The host's virtual microphone holds 40 ms, so part of each host pause is heard.
    bool pass = first && second && blocks > 100 && gaps < blocks * (pauses == "viewer" ? 0.15 : 0.22) &&
                last1 - off1 < (pauses == "viewer" ? 0.35 : 0.2);
    printf("%s pausing: %s\n", pauses.c_str(), pass ? "PASS" : "FAIL");
    fflush(stdout);
    _Exit(pass ? 0 : 1);
  }
  bool pass = first && second && first - start < 0.2 && second - on2 < 0.2 && last1 - off1 < 0.25 && last2 - off2 < 0.25 &&
              blocks > 100 && gaps == 0 && tone > 0.9 * energy;
  puts(pass ? "PASS" : "FAIL");
  fflush(stdout);
  _Exit(pass ? 0 : 1);
}
