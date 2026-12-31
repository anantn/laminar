#include <pulse/pulseaudio.h>
#include <atomic>

// Record what the computer plays: the monitor of PULSE_SOURCE's sink, or of the
// default one. Never fall back to a mic.
struct Monitor {
  pa_mainloop *loop = nullptr;
  pa_context *context = nullptr;
  pa_stream *stream = nullptr;
  const char *source = getenv("PULSE_SOURCE") ?: "@DEFAULT_MONITOR@";
  ~Monitor() {
    if (stream) pa_stream_unref(stream);
    if (context) pa_context_disconnect(context), pa_context_unref(context);
    if (loop) pa_mainloop_free(loop);
  }
  bool pump(Live *live, const std::atomic<bool> *stop = nullptr) {
    if (!loop) {
      std::string_view name = source;
      if (name != "@DEFAULT_MONITOR@" && !name.ends_with(".monitor")) return false;
      loop = pa_mainloop_new();
      if (!loop) return false;
      context = pa_context_new(pa_mainloop_get_api(loop), "Laminar");
      if (!context || pa_context_connect(context, nullptr, PA_CONTEXT_NOAUTOSPAWN, nullptr) < 0)
        return false;
    }
    // One turn handles one message, and a slow picture leaves several fragments.
    for (int i = 0, n = 1; i < 256 && n > 0; ++i)
      if ((n = pa_mainloop_iterate(loop, 0, nullptr)) < 0) return false;
    auto state = pa_context_get_state(context);
    if (state != PA_CONTEXT_READY) return PA_CONTEXT_IS_GOOD(state);
    if (!stream) {
      pa_sample_spec spec{PA_SAMPLE_FLOAT32NE, 48000, 2};
      pa_buffer_attr attr{153600, ~0u, ~0u, ~0u, 1920}; // ride out 400 ms host stalls
      stream = pa_stream_new(context, "Output", &spec, nullptr);
      return stream && pa_stream_connect_record(
                           stream, source, &attr,
                           pa_stream_flags_t(PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE)) >= 0;
    }
    auto status = pa_stream_get_state(stream);
    if (status != PA_STREAM_READY) return PA_STREAM_IS_GOOD(status);
    // Drain accumulated 5 ms fragments after a blocking capture or encode.
    // Preserve Pulse holes as silence so the Opus sample clock cannot slip.
    static const float silence[9600]{};
    for (int i = 0; i < 32; ++i) {
      if (stop && *stop) return true;
      const void *data;
      size_t bytes;
      if (pa_stream_peek(stream, &data, &bytes) < 0) return false;
      if (!bytes) break;
      if (bytes % 8) return false;
      // After a long stall Pulse hands over one large chunk or hole; take it all.
      for (size_t done = 0; done < bytes;) {
        auto n = data ? bytes - done : std::min(bytes - done, sizeof(silence));
        auto pcm = data ? reinterpret_cast<const float *>(static_cast<const char *>(data) + done) : silence;
        if (stop && *stop) break;
        if (live_capture(live, pcm, n / 8) < 0) return false;
        done += n;
      }
      if (pa_stream_drop(stream) < 0) return false;
    }
    return true;
  }
};
