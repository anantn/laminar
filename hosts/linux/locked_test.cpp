// logind's word and a lock screen's name, on this machine. Nothing here is locked.
//   g++ -std=c++20 hosts/linux/locked_test.cpp -pthread -o /tmp/locked && /tmp/locked
#include "locked.h"

#include <cstdlib>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <unistd.h>

static int failures = 0;
static void check(bool ok, const char *what) {
  printf("%s %s\n", ok ? "ok  " : "FAIL", what);
  failures += !ok;
}
static void wait(int ms) { usleep(ms * 1000); }

int main() {
  check(Locked::screen("i3lock") && Locked::screen("kscreenlocker_g") && !Locked::screen("xscreensaver"), "names");
  check(!Locked::program(), "no lock screen runs here");
  Locked l;
  l.now();
  wait(1500);
  check(!l.now(), "open");
  int pipes[2];
  if (pipe(pipes)) return 1;
  pid_t child = fork();
  if (!child) {
    close(pipes[1]);
    prctl(PR_SET_NAME, "kscreenlocker_greet");
    char c;
    exit(read(pipes[0], &c, 1) != 0);
  }
  l.now(), wait(1500);
  check(l.now(), "a lock screen started");
  // Before typing, an old answer is asked again at once, not a second later.
  auto until = [&](bool want) {
    auto began = Locked::Clock::now();
    while (!l.sure() || l.now() != want)
      if (wait(1); Locked::Clock::now() - began > std::chrono::seconds(3)) return -1;
    return int(std::chrono::duration_cast<std::chrono::milliseconds>(Locked::Clock::now() - began).count());
  };
  wait(400);
  check(!l.sure(), "an old answer isn't current");
  int took = until(true);
  printf("a current answer took %d ms\n", took);
  check(took >= 0 && took < 250, "and a current one comes soon");
  close(pipes[1]);
  waitpid(child, nullptr, 0);
  wait(1500), l.now(), wait(1500);
  check(!l.now(), "and went");
  // As a desktop tells logind. For this login session alone, which locks nothing.
  int hint = Locked::hint();
  if (getenv("LOCKED_HINT_TEST") && hint >= 0) {
    auto say = [](const char *yes) {
      return !system((std::string("busctl call org.freedesktop.login1 /org/freedesktop/login1/session/auto "
                                  "org.freedesktop.login1.Session SetLockedHint b ") + yes).c_str());
    };
    check(say("true"), "told logind");
    wait(1500), l.now(), wait(1500);
    check(l.now(), "logind says locked");
    check(say("false"), "told logind again");
    wait(1500), l.now(), wait(1500);
    check(!l.now(), "logind says open");
  }
  printf("hint %d\n", hint);
  return failures;
}
