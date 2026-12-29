// share.h with a made-up core: which devices are here, and when each was last seen, goes by id.
//   x86_64-w64-mingw32-g++ -std=c++20 -static -Icore/live/include hosts/windows/share_test.cpp -lole32 -o share-test.exe
#include "share.h"
#include <cassert>
#include <cstring>

static std::string viewers;
extern "C" {
int32_t live_viewers(const Settings *, char *out) { return strcpy(out, viewers.c_str()), 1; }
int32_t live_viewer_added(const Settings *, const char *, char *out) { return *out = 0, 1; }
int32_t live_share_publish(const ShareServer *, const char *) { return 1; }
int32_t dictation_setup(const char *, int32_t, DictationModel *) { return 0; }
}

int main() {
  const std::string old = "d925ef6a8fa3e93e", now = "f4412becfed2e87b";
  viewers = now + "  iPhone\n" + old + "  iPhone\n"; // paired twice, so one name
  auto &s = share::state();
  s.seen = {{old, 1000}, {now, 0}};
  Settings none{};
  s.list(none, now);
  assert(s.here == std::set<std::string>{now});
  assert(s.seen[old] == 1000 && s.seen[now] > 1000);
  assert(s.devices.find("\"last_seen\":1000,\"live\":false") != std::string::npos);
  s.list(none, "");
  assert(s.here.empty() && s.seen[old] == 1000);
  puts("PASS last seen by id");
}
