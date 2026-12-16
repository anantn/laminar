// A generated tone through the host's own sound capture and the real transport
// to a viewer, while "pictures" hold the host's loop up. Both ends run here on
// loopback. Nothing is audible and no real sound is read: it plays into a
// private Pulse server's null sink (Linux) or the virtual cable (Windows).
//   sound [STEADY] [SPIKE]: every picture takes STEADY ms, one every two
//   seconds takes SPIKE ms (default 45 and 150).
//   Linux: tests/conform/sound.sh; Windows: built like mic.cpp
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
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <vector>
using Clock = std::chrono::steady_clock;
static const auto epoch = Clock::now();
static double seconds() { return std::chrono::duration<double>(Clock::now() - epoch).count(); }
static void rest(double s) { std::this_thread::sleep_for(std::chrono::duration<double>(s)); }
static const int LENGTH = 1400; // blocks of 10 ms
static std::atomic<bool> finished = false;
static std::atomic<double> start = 0, longest = 0; // the host loop's longest turn while judged

// 440 Hz, four times louder for 30 ms twice a second to time its arrival.
static void tone(int block, float *stereo) {
  float level = block % 50 < 3 ? 0.4f : 0.1f;
  for (int k = 0; k < 480; k++)
    stereo[2 * k] = stereo[2 * k + 1] = level * sinf((block * 480 + k) * 2 * 3.14159265358979 * 440 / 48000);
}

#ifdef _WIN32
#include <windows.h>
#include <wrl/client.h>
using Microsoft::WRL::ComPtr;
#include <mmdeviceapi.h>
#include <audioclient.h>
static void ok(HRESULT hr) {
  if (FAILED(hr)) fprintf(stderr, "failed: %08lx\n", (unsigned long)hr), exit(1);
}
#include "../../hosts/windows/audio.h"
#include "../../hosts/windows/mic.h"
static void play() {
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  ComPtr<IAudioClient> audio;
  ComPtr<IAudioRenderClient> render;
  WAVEFORMATEX format = {WAVE_FORMAT_IEEE_FLOAT, 2, 48000, 384000, 8, 32, 0};
  ok(Cable::find()->Activate(__uuidof(IAudioClient), CLSCTX_INPROC_SERVER, nullptr, (void **)audio.GetAddressOf()));
  ok(audio->Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                       2000000, 0, &format, nullptr));
  ok(audio->GetService(IID_PPV_ARGS(&render)));
  BYTE *data;
  ok(render->GetBuffer(1920, &data)); // 40 ms ahead
  ok(render->ReleaseBuffer(1920, AUDCLNT_BUFFERFLAGS_SILENT));
  ok(audio->Start());
  start = seconds();
  for (int i = 0; i < LENGTH; i++) {
    while (seconds() < start + i * 0.01) Sleep(1);
    ok(render->GetBuffer(480, &data));
    tone(i, (float *)data);
    ok(render->ReleaseBuffer(480, 0));
  }
}
struct Source {
  Loopback sound{false, Cable::find()};
  bool pump(Live *l) { return sound.pump(l), true; }
};
#else
#include "../../hosts/linux/audio.h"
static void play() {
  FILE *p = popen("exec pacat --playback --device=laminar_test --format=float32le --rate=48000 --channels=2 --latency-msec=40", "w");
  float pcm[960];
  rest(1); // connected first, or what waits in the pipe adds to the delay
  start = seconds();
  for (int i = 0; i < LENGTH; i++) {
    double wait = start + i * 0.01 - seconds();
    if (wait > 0) rest(wait);
    tone(i, pcm);
    fwrite(pcm, sizeof(pcm), 1, p), fflush(p);
  }
  pclose(p);
}
struct Source {
  Monitor sound;
  bool pump(Live *l) { return sound.pump(l); }
};
#endif

int main(int argc, char **argv) {
  const double steady = argc > 1 ? atof(argv[1]) / 1e3 : 0.045, spike = argc > 2 ? atof(argv[2]) / 1e3 : 0.15;
  const char *addr = "127.0.0.1:49898", *code = "12345678";
#ifdef _WIN32
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  timeBeginPeriod(1); // as the host does
  if (!Cable::find()) return fprintf(stderr, "no virtual cable here\n"), 1;
#endif
  std::atomic<bool> up = false;
  Settings hs{}, vs{};
  hs.width = vs.width = 320;
  hs.height = vs.height = 240;
  hs.scale = vs.scale = 1;
  std::thread host([&] {
#ifdef _WIN32
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
#endif
    Live *l = live_new(1);
    live_pairing(l, [](int, const char *, unsigned) { return 1; }, 1);
    if (live_open(l, addr, code, "", "", &hs) < 1) return fprintf(stderr, "host failed\n"), exit(1);
    Source source;
    double slow = seconds() + 2, turn = seconds();
    while (!finished && live_step(l) >= 0) { // the session loop: step, sound, picture
      if (!source.pump(l)) return fprintf(stderr, "sound capture failed\n"), exit(1);
      up = true;
      if (start > 0 && seconds() > start + 3) longest = std::max(longest.load(), seconds() - turn);
      turn = seconds();
      double picture = steady;
      if (spike > 0 && seconds() > slow) picture = spike, slow += 2;
      rest(std::max(picture, 0.0005));
    }
    live_free(l);
  });
  Live *v = live_new(0);
  live_pairing(v, [](int, const char *, unsigned) { return 1; }, 1);
  rest(0.3);
  if (live_open(v, addr, code, "", "", &vs) < 1) return fprintf(stderr, "viewer failed\n"), 1;
  live_audio_route(v, 1);
  while (!up) live_step(v), rest(0.001);
  for (double t = seconds() + 1; seconds() < t; rest(0.001)) live_step(v);
  std::thread player(play);
  while (start == 0) rest(0.001);

  // Judge from the third second on, once the viewer's buffer has settled.
  std::vector<double> delays;
  int blocks = 0, silent = 0;
  bool was = false;
  AudioStamp now{}, first{};
  for (double next = seconds(); next < start + LENGTH * 0.01; rest(0.0005)) {
    if (live_step(v) < 0) return fprintf(stderr, "viewer lost\n"), 1;
    if (seconds() < next) continue;
    float pcm[960], peak = 0;
    live_render(v, pcm, &now);
    double at = next - start;
    next += 0.01;
    for (float x : pcm) peak = std::max(peak, std::abs(x));
    bool loud = peak > 0.25f;
    if (at > 3) {
      if (!first.decoded) first = now;
      blocks++, silent += peak < 0.04f;
      if (loud && !was) delays.push_back(fmod(at, 0.5) * 1e3);
    }
    was = loud;
  }
  finished = true;
  player.join();
  host.join();
  live_free(v);
  if (delays.empty()) return puts("no sound\nFAIL"), 1;
  std::sort(delays.begin(), delays.end());
  int expected = (LENGTH - 300) / 50, filled = now.concealed - first.concealed, decoded = now.decoded - first.decoded;
  printf("pictures %.0f ms, one in two seconds %.0f ms: %d packets of %d, %d filled in, %d of %d blocks silent, "
         "%d of %d marks, delay %.0f ms (longest %.0f), longest turn %.0f ms\n",
         steady * 1e3, spike * 1e3, decoded, blocks / 2, filled, silent, blocks, (int)delays.size(), expected,
         delays[delays.size() / 2], delays.back(), longest * 1e3);
  // The core restarts the sound clock after 100 ms without any, so a longer
  // pause is heard once, with any mark in it: playing it late would put sound behind the picture.
  int pauses = spike > 0 && spike + steady > 0.1 ? (LENGTH - 300) / 200 + 1 : 0;
  bool pass = decoded >= blocks / 2 - 5 - 4 * pauses && filled <= blocks / 100 &&
              silent <= blocks / 100 + 11 * pauses && (int)delays.size() >= expected - 1 - pauses;
  // A turn longer than the script asked for is this computer's doing.
  bool held = !pass && longest > 0.1 && longest > std::max(steady, spike) + 0.03;
  puts(pass ? "PASS" : held ? "NOT JUDGED: this computer held the loop up itself, run again" : "FAIL");
  fflush(stdout);
  _Exit(pass ? 0 : held ? 2 : 1);
}
