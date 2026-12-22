// The list of monitors a viewer can choose from. With --list, this PC's own. Changes nothing.
#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include "monitors.h"
#undef NDEBUG
#include <cassert>

static ccd::Config desk(std::vector<std::pair<const wchar_t *, POINTL>> all) {
  ccd::Config c;
  for (auto &[name, at] : all) {
    UINT i = UINT(c.names.size());
    c.names.push_back(name);
    ccd::Path p{};
    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
    p.sourceInfo.modeInfoIdx = 2 * i;
    p.targetInfo.modeInfoIdx = 2 * i + 1;
    c.paths.push_back(p);
    ccd::Mode m{};
    m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    m.sourceMode = {1920, 1080, DISPLAYCONFIG_PIXELFORMAT_32BPP, at};
    c.modes.push_back(m);
    m = {};
    m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
    c.modes.push_back(m);
  }
  return c;
}
int main(int argc, char **argv) {
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  if (argc == 2 && !strcmp(argv[1], "--list")) {
    auto text = monitors::text();
    fwrite(text.data(), 1, text.size(), stdout);
    return text.empty();
  }
  auto left = L"\\\\?\\DISPLAY#ACI27F6#5&2&0&UID4355#{e6}", dell = L"\\\\?\\DISPLAY#DELA0FA#5&2&0&UID4353#{e6}",
       right = L"\\\\?\\DISPLAY#ACI27F6#5&2&0&UID4357#{e6}", ours = L"\\\\?\\DISPLAY#SMKD1CE#1&1&0&UID256#{e6}";
  auto all = monitors::list(desk({{left, {-1920, 0}}, {dell, {0, 0}}, {right, {1920, 0}}, {ours, {3840, 0}}}));
  // The primary one leads, two of a kind stay apart, and ours is not one of them.
  assert(all.size() == 3 && all[0].id == monitors::id(dell) && all[1].id == monitors::id(left) && all[2].id == monitors::id(right));
  assert(all[1].id != all[2].id && all[1].id.size() == 16 && all[1].r.left == -1920 && all[1].r.right == 0);
  // Windows writes the same path in either case.
  assert(monitors::id(L"DISPLAY#AbC") == monitors::id(L"display#aBc"));
  // Two that show the same count once.
  assert(monitors::list(desk({{dell, {0, 0}}, {left, {0, 0}}})).size() == 1);
  puts("PASS monitors");
}
