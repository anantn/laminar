#include <fcntl.h>
#include <pulse/pulseaudio.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>
#include <atomic>
#include <fstream>
#include <string_view>
#include <thread>
#include <utility>

// "Laminar Mic": a PulseAudio (or PipeWire) source that apps record from, fed
// through a private FIFO. It exists while the host runs and is silent unless a
// viewer is speaking. A source, not a null sink with a monitor: a new sink
// makes module-always-sink drop the sink whose monitor we stream.
struct Microphone {
  static std::string path() { return std::string(getenv("HOME")) + "/.laminar/mic"; }
  std::string file = path();
  std::atomic<int> fifo = -1;
  std::atomic<unsigned> head = 0, tail = 0; // samples written by the session, read by the feeder
  float queue[1920];
  uint64_t due = 0;
  std::jthread feeder;

  bool pactl(const std::string &args) const { return !system(("pactl " + args + " >/dev/null 2>&1").c_str()); }
  std::string module() const {
    return "$(pactl list short modules | awk '/module-pipe-source/ && index($0, \"" + file + "\") {print $1}')";
  }
  // Whether a host that runs feeds this file: it holds a lock on it.
  // Two gaps left: looking takes the lock for an instant, and a host that takes
  // its own right then goes without and counts as dead. And a missing file
  // counts as dead, so two hosts that share a sound server but not a file
  // system, as with one in a container, remove each other's.
  static bool fed(const std::string &file) {
    int fd = open(file.c_str(), O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return errno != ENOENT; // another user's
    bool fed = flock(fd, LOCK_EX | LOCK_NB);
    close(fd); // and with it the lock
    return fed;
  }
  // A host that was killed leaves its source behind, maybe as the default, and
  // apps hear nothing from it. The same home's next host replaces it below. One
  // from another home, as of a test or a second user account, is removed here.
  static void tidy() {
    FILE *all = popen("pactl list short modules 2>/dev/null", "r");
    if (!all) return;
    char line[8192];
    std::string gone;
    while (fgets(line, sizeof line, all)) {
      std::string_view l = line;
      auto from = l.find(" file="), to = l.find(" source_properties=");
      if (l.find("\tmodule-pipe-source\t") == l.npos || l.find("source_name=laminar_mic ") == l.npos || from == l.npos || to == l.npos || to < from) continue;
      if (std::string file(l.substr(from + 6, to - from - 6)); !fed(file)) gone += " " + std::to_string(atoi(line));
    }
    pclose(all);
    if (!gone.empty()) (void)!system(("for m in" + gone + "; do pactl unload-module $m; done >/dev/null 2>&1").c_str());
  }
  // Before each viewer: load the source unless it's there. Pulse may have restarted.
  bool ready() {
    tidy();
    if (fifo >= 0 && !system(("test -n \"" + module() + "\" 2>/dev/null").c_str())) return true;
    if (int old = fifo.exchange(-1); old >= 0) close(old);
    if (!access(file.c_str(), F_OK) && fed(file)) return false; // a second host with this home
    unload();
    if (!pactl("load-module module-pipe-source source_name=laminar_mic format=float32le rate=48000 channels=1 "
               "file='" + file + "' source_properties=device.description=Laminar-Mic"))
      return false;
    int fd = open(file.c_str(), O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return false;
    flock(fd, LOCK_EX | LOCK_NB); // see fed
    fcntl(fd, F_SETPIPE_SZ, 4096); // 21 ms at most between the feeder and Pulse
    fifo = fd;
    if (!feeder.joinable()) feeder = std::jthread([this](std::stop_token stop) { feed(stop); });
    return true;
  }
  void unload() const { (void)!system(("for m in " + module() + "; do pactl unload-module $m; done >/dev/null 2>&1").c_str()); }
  ~Microphone() {
    feeder = {};
    if (fifo >= 0) {
      close(fifo);
      unload();
    }
  }
  // Its own thread, so apps get a steady 10 ms clock through encoder stalls and between viewers.
  void feed(std::stop_token stop) {
    auto next = std::chrono::steady_clock::now();
    bool primed = false;
    int full = 0;
    while (!stop.stop_requested()) {
      float block[480]{};
      unsigned t = tail, n = head - t;
      if (n >= 960) primed = true;
      if (n < 480) primed = false;
      if (primed) {
        for (unsigned i = 0; i < 480; i++) block[i] = queue[(t + i) % 1920];
        tail = t + 480;
      }
      if (int fd = fifo; fd >= 0) {
        // Full while nothing records. What waits there is then an old moment
        // of voice, and not for the next app: replace it with the present.
        full = write(fd, block, sizeof(block)) < 0 ? full + 1 : 0;
        if (full >= 5) {
          int old = open(file.c_str(), O_RDONLY | O_NONBLOCK | O_CLOEXEC);
          for (char waste[4096]; old >= 0 && read(old, waste, sizeof(waste)) > 0;) {}
          if (old >= 0) close(old);
        }
      }
      next = std::max(next + std::chrono::milliseconds(10), std::chrono::steady_clock::now() - std::chrono::milliseconds(20));
      std::this_thread::sleep_until(next);
    }
  }
  // From the session loop: decode what is due.
  void pump(Live *live, uint64_t now) {
    if (fifo < 0) return;
    if (now > due + 250'000'000) due = now;
    for (; now >= due; due += 10'000'000) {
      float block[480];
      AudioStamp stamp;
      // After a pause decode everything missed, so the delay stays the same,
      // but keep only the newest that fits.
      if (live_render(live, block, &stamp) != 1 || (now - due) / 10'000'000 >= (1920 - (head - tail)) / 480) continue;
      for (unsigned i = 0; i < 480; i++) queue[(head + i) % 1920] = block[i];
      head += 480;
    }
  }
};
// Whether an app is recording from it. A stream that is paused, or that only
// draws a level meter, isn't listening. Asked from the session loop and never
// waited for: Pulse tells of changes, and once a second we look anyway.
struct Listeners {
  pa_mainloop *loop = nullptr;
  pa_context *context = nullptr;
  bool on = false, asking = false, stale = true, found = false, subscribed = false;
  uint32_t source = PA_INVALID_INDEX;
  std::string file = Microphone::path(), name; // of the source, once it was seen
  uint64_t asked = 0, retry = 0;
  ~Listeners() { close(); }
  // Forgets everything: nobody listens until Pulse says so again.
  void close() {
    if (context) {
      pa_context_set_subscribe_callback(context, nullptr, nullptr);
      pa_context_disconnect(context);
      pa_context_unref(context);
    }
    if (loop) pa_mainloop_free(loop);
    context = nullptr, loop = nullptr;
    on = asking = subscribed = false, stale = true;
  }
  bool check(pa_operation *o) {
    if (o) pa_operation_unref(o);
    return o;
  }
  bool now(uint64_t t) {
    if (!loop) {
      if (t < retry) return false;
      retry = t + 1'000'000'000;
      if (!(loop = pa_mainloop_new())) return false;
      context = pa_context_new(pa_mainloop_get_api(loop), "Laminar");
      if (!context || pa_context_connect(context, nullptr, PA_CONTEXT_NOAUTOSPAWN, nullptr) < 0) return close(), false;
    }
    for (int i = 0, n = 1; i < 64 && n > 0; ++i)
      if ((n = pa_mainloop_iterate(loop, 0, nullptr)) < 0) return close(), false;
    auto state = pa_context_get_state(context);
    if (!PA_CONTEXT_IS_GOOD(state) || (asking && t > asked + 3'000'000'000)) return close(), false;
    if (state != PA_CONTEXT_READY) return false;
    if (!subscribed) {
      subscribed = true;
      pa_context_set_subscribe_callback(
          context, [](pa_context *, pa_subscription_event_type_t, uint32_t, void *p) { static_cast<Listeners *>(p)->stale = true; }, this);
      if (!check(pa_context_subscribe(context, pa_subscription_mask_t(PA_SUBSCRIPTION_MASK_SOURCE | PA_SUBSCRIPTION_MASK_SOURCE_OUTPUT), nullptr, nullptr)))
        return close(), false;
    }
    if (!asking && (stale || t > asked + 1'000'000'000)) {
      stale = found = false, asking = true, asked = t;
      source = PA_INVALID_INDEX;
      // By its file: if another program left a laminar_mic, ours has another
      // name. PipeWire may not tell the file, then the name has to do.
      if (!check(pa_context_get_source_info_list(context, [](pa_context *c, const pa_source_info *i, int end, void *p) {
            auto l = static_cast<Listeners *>(p);
            if (!end) {
              const char *at = pa_proplist_gets(i->proplist, PA_PROP_DEVICE_STRING);
              if (at ? l->file == at : l->source == PA_INVALID_INDEX && !strcmp(i->name, "laminar_mic")) l->source = i->index, l->name = i->name;
            } else if (end < 0 || !l->check(pa_context_get_source_output_info_list(c, outputs, p))) l->on = l->asking = false;
          }, this)))
        return close(), false;
    }
    return on;
  }
  static void outputs(pa_context *, const pa_source_output_info *i, int end, void *p) {
    auto l = static_cast<Listeners *>(p);
    if (!end) l->found |= i->source == l->source && !i->corked && std::string_view(i->resample_method ?: "") != "peaks";
    else l->on = end > 0 && l->found, l->asking = false;
  }
};
// Many apps record from the default source and offer no choice. So Laminar Mic is
// the default while the viewer has its microphone switched on, and then the
// person's own again. That one is on file first: a host that was killed leaves
// it to the next one. Another choice made meanwhile stays.
struct DefaultSource {
  bool on = false;
  std::jthread work; // pactl takes some ten ms, too long for the session loop

  static std::string file() { return Microphone::path() + "-before"; }
  static std::string now() {
    std::string name;
    if (FILE *p = popen("pactl get-default-source 2>/dev/null", "r")) {
      for (int c; (c = fgetc(p)) != EOF && c != '\n';) name += char(c);
      pclose(p);
    }
    return name;
  }
  static bool present(const std::string &name) {
    bool found = false;
    if (FILE *p = popen("pactl list short sources 2>/dev/null", "r")) {
      for (char line[4096]; fgets(line, sizeof line, p);) {
        std::string_view l = line;
        auto from = l.find('\t'), to = l.find('\t', from + 1);
        found |= from != l.npos && to != l.npos && l.substr(from + 1, to - from - 1) == name;
      }
      pclose(p);
    }
    return found;
  }
  // Without a shell: the names come from the sound server.
  static bool choose(const std::string &name) {
    pid_t child = fork();
    if (!child) {
      if (int null = open("/dev/null", O_WRONLY); null >= 0) dup2(null, 1), dup2(null, 2);
      execlp("pactl", "pactl", "set-default-source", name.c_str(), nullptr);
      _exit(1);
    }
    int status = 1;
    if (child < 0 || waitpid(child, &status, 0) != child || status) return false;
    // PipeWire says yes first and changes it a moment later.
    for (int i = 0; i < 25 && now() != name; i++) std::this_thread::sleep_for(std::chrono::milliseconds(20));
    return now() == name;
  }
  static void take(const std::string &ours) {
    auto before = now();
    if (before.empty() || before == ours) return;
    std::ofstream out(file(), std::ios::trunc);
    if (!(out << ours << '\n' << before << '\n' << std::flush)) return;
    if (choose(ours)) fprintf(stderr, "Default microphone: %s instead of %s\n", ours.c_str(), before.c_str());
    else putBack();
  }
  static void putBack() {
    std::ifstream in(file());
    std::string ours, before;
    if (!std::getline(in, ours) || !std::getline(in, before)) return;
    if (now() == ours && present(before)) {
      bool back = choose(before);
      fprintf(stderr, "Default microphone: %s %s\n", back ? "back to" : "can't go back to", before.c_str());
      if (!back) return; // the next host tries again
    }
    unlink(file().c_str());
  }
  void follow(bool wanted, const std::string &ours) {
    if (wanted == on || (wanted && ours.empty())) return;
    on = wanted;
    // After the one before, which this waits for there and not here.
    work = std::jthread([=, last = std::move(work)]() mutable {
      last = {};
      wanted ? take(ours) : putBack();
    });
  }
  // The session is over.
  void end() {
    work = {};
    if (std::exchange(on, false)) putBack();
  }
};
