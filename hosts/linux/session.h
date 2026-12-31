// One viewer on a Linux desktop. The host supplies its mouse, keyboard and pointer.
#pragma once
#include "Feel.h"
#include "reach.h"
#include "audio.h"
#include "mic.h"
#include "pad.h"
#include "locked.h"
#include "playing.h"

template <class Host> struct Session {
  explicit Session(Live *l) : live(l) {}
  Live *live;
  Pads pads;
  std::optional<Monitor> audio;
  Microphone mic;
  Listeners apps;
  DefaultSource source;
  Video video;
  Rate rate;
  using Clock = std::chrono::steady_clock;
  Clock::time_point soundRetry{}, checked{};
  bool failed = false;

  void attach(Adapter adapter, bool beside = false) {
    adapter.surface = [](void *p, unsigned w, unsigned h, bool av1, const VideoSettings *s, uint8_t *dst,
                         size_t cap, uint8_t *qp) {
      auto host = static_cast<Host *>(p);
      auto n = host->video.encode(w, h, av1, *s, dst, cap, qp);
      if (!n) host->failed = true;
      host->rate.update(s->bps);
      return n;
    };
    if (adapter.inject && !beside) adapter.controller = [](void *p, Pad pad) { static_cast<Host *>(p)->pads.sample(pad); };
    static Playing playing;
    adapter.playing = [] { return playing.on.load(); };
    static Locked screen;
    adapter.locked = [] { return screen.now(); };
    adapter.sure = [] { return screen.sure(); };
    live_adapter(live, adapter);
    // Before the source of a host that was killed goes away.
    if (!beside && !Microphone::fed(Microphone::path())) DefaultSource::putBack();
    live_microphone(live, !beside && mic.ready() ? 2 : 0);
  }

  int poll(Capture &capture, uint64_t now) {
    auto clock = Clock::now();
    if (clock - checked > std::chrono::seconds(1)) {
      checked = clock;
      static_cast<Host *>(this)->check();
      pads.expire(clock);
    }
    // Even if sound came back on between polls, discard what Pulse kept.
    if (Reach::discardAudio) {
      audio.reset();
      soundRetry = {};
      Reach::discardAudio = false;
    }
    if (Reach::audio && clock >= soundRetry) {
      if (!audio) audio.emplace();
      if (!audio->pump(live, &Reach::discardAudio)) {
        if (soundRetry == Clock::time_point{}) fprintf(stderr, "No sound: Pulse monitor unavailable, trying again every second\n");
        audio.reset();
        soundRetry = clock + std::chrono::seconds(1);
      }
    }
    mic.pump(live, now);
    if (live_mic_use(live, -1) >= 0) live_mic_use(live, apps.now(now)), source.follow(live_mic_wanted(live) == 1, apps.name);
    pads.service([&](Feel f) { return deliver(live, f); }, clock);
    if (!failed) failed = !capture.poll(video, live);
    return failed || stopping ? -1 : 250;
  }

  void settle() {
    video.wait();
    live_settle(live); // the engine may still read the capture's last picture
  }
};
