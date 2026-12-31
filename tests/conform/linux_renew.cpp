// Each check stands for ten seconds. No package, cgroup or signal needed.
#include "../../hosts/linux/renew.h"
#include <barrier>
#undef NDEBUG
#include <cassert>

static bool no() { return false; }
static bool starts(const std::string &) { return true; }
static void wait(Renew &r) {
  for (int i = 0; i < 4; ++i) assert(!r.check("new", no, no, starts));
}

int main() {
  Renew r;
  wait(r);
  // A whole session can fit inside the check.
  assert(!r.check("new", no, no, [](const auto &) {
    Renew::Serving on;
    assert(on.admitted);
    return true;
  }));

  // Nor may it end while a new device shows its code.
  wait(r);
  Renew::asked(180);
  assert(!r.check("new", no, no, starts));
  Renew::asked(0);
  wait(r);
  assert(!r.check("new", no, no, [](const auto &) { return Renew::asked(180), true; }));
  Renew::asked(0);

  std::barrier line(2);
  auto meet = [&] { line.arrive_and_wait(); };
  int sessions = 0, restarts = 0;
  for (int i = 0; i < 1002; ++i) {
    wait(r);
    // Give each side the lead once, then let them race from the same line.
    bool restart;
    std::thread watcher([&] {
      bool checked = false;
      restart = r.check("new", no, no, [&](const auto &) {
        checked = true;
        meet();
        if (i == 0) meet(); // stay in starts until the viewer is in
        return true;
      });
      assert(checked); // otherwise the viewer would wait forever
      if (i == 1) meet(); // already claimed when the viewer arrives
    });
    meet();
    if (i == 1) meet();
    {
      Renew::Serving on;
      if (i == 0) meet();
      watcher.join();
      assert(on.admitted != restart);
      if (i == 0) assert(on.admitted);
      if (i == 1) assert(restart);
      sessions += on.admitted;
      restarts += restart;
      if (on.admitted) {
        wait(r);
        assert(!r.check("new", no, no, starts));
        Renew::state = Renew::Streaming;
        wait(r);
        assert(!r.check("new", no, no, starts));
      }
    }
    if (restart) assert(Renew::state == Renew::Ending);
    else {
      wait(r);
      assert(r.check("new", no, no, starts));
    }
    Renew::state = Renew::Idle; // next host
  }
  assert(sessions && restarts);
}
