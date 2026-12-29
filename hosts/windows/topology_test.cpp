#define LAMINAR_NOTE_STDERR
#define _WIN32_WINNT 0x0A00
#define NOMINMAX
#include "watch.h"
#include "shepherd.h"
#include <cassert>
using namespace ccd;

static Config fixture() {
  Config c;
  for (UINT i = 0; i < 3; ++i) {
    c.names.push_back(L"DISPLAY#" + std::to_wstring(i));
    Path p{};
    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
    p.sourceInfo.id = i;
    p.sourceInfo.modeInfoIdx = 2 * i;
    p.targetInfo.modeInfoIdx = 2 * i + 1;
    p.targetInfo.refreshRate = {60000, 1000};
    c.paths.push_back(p);
    Mode m{};
    m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    m.sourceMode = {1920, 1080, DISPLAYCONFIG_PIXELFORMAT_32BPP, {(LONG(i) - 1) * 1920, 0}};
    c.modes.push_back(m);
    m = {};
    m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
    c.modes.push_back(m);
  }
  return c;
}
// The comparison build uses these tests with the old topology.h too.
template <class C> static void lateMoves(const C &saved) {
  if constexpr (requires { Desktop{}.restore(saved, saved).front().left; }) {
    auto late = Desktop{}.restore(saved, saved);
    assert(late.empty());
    auto &left = late.emplace_back().left;
    left.rect = {0, 0, 1920, 1080};
    left.p.showCmd = SW_SHOWMAXIMIZED;
    left.p.rcNormalPosition = {100, 50, 800, 650};
    auto later = left;
    assert(left.matches(later));
    OffsetRect(&later.rect, 1920, 0);
    assert(!left.matches(later)); // maximized elsewhere, same restore rectangle
    later = left;
    OffsetRect(&later.p.rcNormalPosition, 1, 0);
    assert(!left.matches(later)); // same screen rectangle, another restore rectangle
    later = left;
    later.p.showCmd = SW_SHOWNORMAL;
    assert(!left.matches(later));
    fprintf(stderr, "PASS late window move and state checks\n");
  }
}
template <class C> static void extension(const C &saved) {
  virtual_display::Target target{LUID{}, 13};
  if constexpr (requires { extended(saved, saved, target, 1280, 762, 120); }) {
    auto all = saved;
    all.paths[0].targetInfo.id = 41;
    Path p{};
    p.targetInfo.targetAvailable = TRUE;
    p.targetInfo.id = 13;
    p.sourceInfo.id = 1;
    all.paths.push_back(p);
    all.names.push_back(L"Laminar");
    auto build = [&] { return extended(saved, all, target, 1280, 762, 120); };
    assert(!attempt(build)); // only a busy source offered
    p.sourceInfo.id = 7;
    all.paths.push_back(p);
    all.names.push_back(L"Laminar");
    auto c = build();
    auto &s = c.source(3);
    auto &t = c.paths[3].targetInfo;
    assert(c.paths[0].targetInfo.id == 41 && c.paths[3].sourceInfo.id == 7);
    assert(s.position.x == 3840 && !s.position.y && s.width == 1280 && s.height == 762);
    assert(c.paths[3].flags == DISPLAYCONFIG_PATH_ACTIVE && t.modeInfoIdx == DISPLAYCONFIG_PATH_MODE_IDX_INVALID);
    assert(t.refreshRate.Numerator == 120 && t.refreshRate.Denominator == 1);
    all.paths[1].sourceInfo.adapterId.LowPart = 42;
    assert(build().paths[3].sourceInfo.id == 1);
    all.paths[3].targetInfo.adapterId.LowPart = 42;
    all.paths.pop_back();
    all.names.pop_back();
    assert(!attempt(build));
    fprintf(stderr, "PASS extension, position, offered sources and adapter IDs\n");
  }
}
struct Fake {
  Config current;
  int applied = 0, fallback = 0;
  int fail = 0;
  Config active() { return current; }
  Config available() { return fixture(); }
  void wait() {}
  void apply(const Config &c) {
    ++applied;
    if (!fail)
      current = c;
  }
  void database(const Config &c) {
    ++fallback;
    if (fail < 2)
      current = c;
  }
};
int main(int argc, char **argv) try {
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  if (argc == 2 && !strcmp(argv[1], "--validate")) {
    wchar_t file[MAX_PATH];
    auto n = GetModuleFileNameW(nullptr, file, MAX_PATH);
    require(n && n < MAX_PATH, "Test path");
    auto dir = Name(file).substr(0, Name(file).rfind(L'\\') + 1);
    if (!_wfreopen((dir + L"validate.log").c_str(), L"wx", stderr))
      return 2;
    DWORD session;
    require(ProcessIdToSessionId(GetCurrentProcessId(), &session) &&
                session == WTSGetActiveConsoleSessionId(),
            "Inactive session");
    HANDLE token;
    TOKEN_ELEVATION e{};
    DWORD len;
    require(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token) &&
                GetTokenInformation(token, TokenElevation, &e, sizeof(e), &len) &&
                !e.TokenIsElevated,
            "Elevated");
    CloseHandle(token);
    LASTINPUTINFO idle{sizeof(idle), 0};
    require(GetLastInputInfo(&idle), "Idle query");
    fprintf(stderr, "Console idle ms %lu\n", GetTickCount() - idle.dwTime);
    Config before = query();
    before.log("Before dry run");
    bool ok = attempt([&] {
      require(before.names.size() > 1, "Need a secondary");
      Journal journal{dir + L"dry.bin"};
      journal.save(before);
      auto snapshot = journal.load();
      require(snapshot.matches(before), "Active journal mismatch");
      require(DeleteFileW(journal.file.c_str()), "Dry journal cleanup");
      fprintf(stderr, "Active journal round trip passed\n");
      auto change = before;
      change.translate((before.primary() + 1) % before.names.size());
      change.log("Proposed only");
      submit(change, false);
      submit(change.single(change.primary()), false);
      submit(reactivated(snapshot, query(QDC_ALL_PATHS)), false);
      submit(change.restored(snapshot), false);
    });
    auto after = query();
    after.log("After dry run");
    require(after.matches(before), "Dry run mismatch");
    fprintf(stderr, "Topology unchanged\n");
    return ok ? 0 : 1;
  }
  require(argc == 1, "Bad arguments");
  MONITORINFO phone{
      sizeof(MONITORINFO), {0, 0, 960, 1440}, {0, 0, 960, 1400}, MONITORINFOF_PRIMARY};
  WINDOWPLACEMENT from{};
  from.showCmd = SW_SHOWMAXIMIZED;
  from.rcNormalPosition = {-1920, 0, 0, 1080};
  auto placed = window_placement::center(from, phone);
  RECT expected{0, 160, 960, 1240};
  assert(placed.showCmd == SW_SHOWMAXIMIZED && EqualRect(&placed.rcNormalPosition, &expected));
  assert(window_placement::same(placed, placed));
  auto user = placed;
  user.showCmd = SW_SHOWNORMAL;
  assert(!window_placement::same(placed, user));
  user = placed;
  OffsetRect(&user.rcNormalPosition, 1, 0);
  assert(!window_placement::same(placed, user));
  fprintf(stderr, "PASS work area fit, maximization, manual move and state comparison\n");
  // A real desk's second screen was 5360 pixels left of the temporary primary. Its origin
  // returns to zero on disconnect, even when Windows leaves the app behind.
  WINDOWPLACEMENT dell{};
  dell.showCmd = SW_SHOWNORMAL;
  dell.rcNormalPosition = {-5100, 180, -4380, 660};
  auto home = window_placement::atHome(dell, {-5360, 0}, {0, 0});
  RECT normal{260, 180, 980, 660};
  assert(EqualRect(&home.rcNormalPosition, &normal));
  assert(window_placement::same(window_placement::atHome(home, {0, 0}, {-5360, 0}), dell));
  fprintf(stderr, "PASS window restore across primary origin change\n");
  auto saved = fixture();
  lateMoves(saved);
  assert(virtual_display::goneAfter(ERROR_NOT_FOUND, 0) && !virtual_display::goneAfter(ERROR_GEN_FAILURE, 2999) &&
         virtual_display::goneAfter(ERROR_GEN_FAILURE, 3000));
  extension(saved);
  auto single = saved.single(2);
  assert(single.paths.size() == 1 && single.primary() == 0 && single.names[0] == saved.names[2]);
  auto extended = saved;
  extended.translate(2);
  auto original = saved;
  original.paths.pop_back();
  original.names.pop_back();
  auto &targetName = saved.names[2];
  // Seen on a PC with three monitors: all of them on, but at other places and rates.
  assert(extended.arranged(saved) && extended.arranged(original) && !single.arranged(original));
  auto elsewhere = extended;
  elsewhere.modes[2].sourceMode.position.x += 1920;
  assert(elsewhere.contains(original) && !elsewhere.arranged(original));
  elsewhere = extended;
  elsewhere.paths[0].targetInfo.refreshRate = {120, 1};
  assert(!elsewhere.arranged(original));
  elsewhere = extended;
  elsewhere.paths[1].targetInfo.rotation = DISPLAYCONFIG_ROTATION_ROTATE90;
  assert(!elsewhere.arranged(original));
  elsewhere = extended;
  elsewhere.modes[0].sourceMode.width = 1280;
  assert(!elsewhere.arranged(original));
  elsewhere = extended;
  elsewhere.paths[2].targetInfo.refreshRate = {120, 1};
  assert(elsewhere.arranged(original)); // only the viewer's display differs
  assert(canKeepRate(60, 60));
  assert(canKeepRate(240, 60));
  assert(!canKeepRate(60, 120));
  assert(readyForCapture(extended, original, targetName, false));
  assert(readyForCapture(single, original, targetName, true));
  assert(!readyForCapture(extended, original, targetName, true)); // monitors came back
  assert(!readyForCapture(single, original, targetName, false));
  assert(!readyForCapture(saved, original, targetName, false)); // no longer primary
  assert(!readyForCapture(single, original, saved.names[1], true)); // another target
  original.names[0] = L"other";
  assert(!readyForCapture(extended, original, targetName, false));
  fprintf(stderr, "PASS kept primary, isolation and monitor set\n");
  auto inventory = saved;
  std::swap(inventory.paths[0], inventory.paths[1]);
  std::swap(inventory.names[0], inventory.names[1]);
  inventory.paths[1].targetInfo.id = 41;
  inventory.paths[1].sourceInfo.adapterId.LowPart = 77;
  auto awake = reactivated(saved, inventory);
  assert(awake.matches(saved) && awake.paths[0].targetInfo.id == 41 &&
         awake.paths[0].sourceInfo.adapterId.LowPart == 77);
  // A monitor duplicated with another adapter's display: listed there, with their shared source.
  inventory.paths[1].sourceInfo.id = 9;
  awake = reactivated(saved, inventory);
  assert(awake.matches(saved) && awake.paths[0].sourceInfo.id == 9 &&
         awake.modes[awake.paths[0].sourceInfo.modeInfoIdx].id == 9);
  // Two that show the same, while one of them is only offered with another source.
  auto twins = saved, offers = saved;
  twins.paths[0].sourceInfo = twins.paths[1].sourceInfo;
  offers.paths[0].sourceInfo.id = 9;
  offers.paths.push_back(offers.paths[1]);
  offers.names.push_back(offers.names[1]);
  offers.paths[3].sourceInfo.id = 9;
  awake = reactivated(twins, offers);
  assert(awake.matches(twins) && awake.paths[0].sourceInfo.id == 9 && awake.paths[1].sourceInfo.id == 9 &&
         awake.paths[0].sourceInfo.modeInfoIdx == awake.paths[1].sourceInfo.modeInfoIdx && awake.paths[2].sourceInfo.id != 9);
  assert(!attempt([&] { reactivated(saved, single); }));
  fprintf(stderr, "PASS isolation, inactive path rebind, missing display refusal\n");
  Slot target{};
  auto extra = saved;
  extra.names[2] = L"Laminar";
  extra.paths[2].targetInfo.id = 13;
  target.publish(GUID{}, LUID{}, 13);
  assert(!target.present(saved, saved) && !target.present(extra, extra) &&
         target.present(extra, saved));
  target.clear();
  assert(!target.present(extra, saved));
  fprintf(stderr, "PASS guard target ownership and release\n");
  auto changed = saved;
  changed.translate(2);
  assert(changed.primary() == 2 && changed.source(0).position.x == -3840);
  changed.translate(1);
  assert(changed.matches(saved));
  changed.translate(0);
  std::swap(changed.paths[0], changed.paths[1]);
  std::swap(changed.names[0], changed.names[1]);
  changed.names[0] = L"display#1";
  changed.paths[0].targetInfo.adapterId.LowPart = 22;
  changed.paths[0].targetInfo.id = 55;
  changed.paths[0].targetInfo.rotation = DISPLAYCONFIG_ROTATION_ROTATE180;
  changed.paths[0].targetInfo.refreshRate = {120, 1};
  changed.modes[0].sourceMode.width = 1280;
  auto repaired = changed.restored(saved);
  assert(repaired.matches(saved));
  assert(repaired.paths[0].targetInfo.adapterId.LowPart == 22 &&
         repaired.paths[0].targetInfo.id == 55);
  repaired.names[0] = L"unexpected";
  assert(!repaired.matches(saved) && !attempt([&] { repaired.restored(saved); }));
  auto duplicate = saved;
  duplicate.names[1] = duplicate.names[0];
  assert(!attempt([&] { duplicate.check(); }));
  auto clone = saved;
  clone.paths[0].sourceInfo.modeInfoIdx = 2;
  clone.translate(2);
  assert(clone.source(0).position.x == -1920 && clone.source(1).position.x == -1920);
  fprintf(stderr,
          "PASS translation, clones, mode and path checks, remap after LUID and ID change\n");
  Journal j{L".\\unit.bin"};
  require(!j.exists(), "Unit file in use");
  window_placement::Window item{};
  item.pid = 42;
  wcscpy(item.image, L"test.exe");
  item.home = {1, home};
  item.home.relative.length = sizeof(WINDOWPLACEMENT);
  item.attached = {window_placement::phone, item.home.relative};
  auto reused = item;
  assert(item.sameOwner(reused));
  reused.kind++;
  assert(!item.sameOwner(reused));
  reused = item;
  reused.birth.dwLowDateTime++;
  assert(!item.sameOwner(reused));
  reused = item;
  reused.image[0] = L'X';
  assert(!item.sameOwner(reused));
  auto shifted = item.attached;
  OffsetRect(&shifted.relative.rcNormalPosition, 100, -20);
  auto displaced = item;
  displaced.preserveMove(shifted);
  assert(displaced.home.matches(item.home)); // still on temporary display
  auto manual = item;
  shifted.monitor = 0;
  manual.preserveMove(shifted);
  assert(manual.home.matches(shifted)); // chosen surviving monitor
  manual.preserveMove(item.home);
  assert(manual.home.matches(shifted)); // guard after host began teardown
  auto minimized = item.home;
  minimized.relative.showCmd = SW_SHOWMINIMIZED;
  auto maximizeLater = minimized;
  maximizeLater.relative.flags |= WPF_RESTORETOMAXIMIZED;
  assert(!minimized.matches(maximizeLater));
  Desktop desk{{-120, 34}, TRUE, {item}};
  j.save(saved, desk);
  Desktop copy;
  assert(j.load(&copy).matches(saved) && copy.hasCursor && copy.cursor.x == -120 &&
         copy.cursor.y == 34 && copy.windows.size() == 1 && copy.windows[0].sameOwner(item) &&
         copy.windows[0].home.matches(item.home) && copy.windows[0].attached.matches(item.attached));
  desk.windows[0] = manual;
  j.save(saved, desk, true);
  assert(j.load(&copy).matches(saved) && copy.windows[0].home.matches(shifted));
  {
    Handle file(CreateFileW(j.file.c_str(), GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr));
    SetFilePointer(file.value, -1, nullptr, FILE_END);
    DWORD n;
    require(WriteFile(file.value, "!", 1, &n, nullptr) && n == 1, "Desktop corruption");
  }
  assert(!attempt([&] { j.load(); }) && DeleteFileW(j.file.c_str()));
  fprintf(stderr, "PASS identity, monitor choice, minimized flags, cursor, checkpoint and corruption\n");
  j.save(saved);
  Fake asleep{single};
  restore(j, asleep);
  assert(asleep.applied == 1 && asleep.current.matches(saved) && !j.exists());
  for (int step = 0; step < 4; ++step) {
    j.save(saved);
    assert(j.load().matches(saved));
    Fake backend{step ? changed : saved};
    backend.fail = step - 1;
    bool success = attempt([&] { restore(j, backend); });
    assert(success == (step < 3) && j.exists() == !success);
    assert(backend.applied == (step >= 1) && backend.fallback == (step >= 2));
  }
  assert(!attempt([&] { j.save(changed); }) && j.load().matches(saved));
  {
    Handle file(CreateFileW(j.file.c_str(), GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr));
    SetFilePointer(file.value, sizeof(Header), nullptr, FILE_BEGIN);
    DWORD n;
    require(WriteFile(file.value, "!", 1, &n, nullptr) && n == 1, "Corruption test");
  }
  Fake f{changed};
  assert(!attempt([&] { restore(j, f); }) && !f.applied && !f.fallback && j.exists());
  DeleteFileW(j.file.c_str());
  DeleteFileW(L"unit.bin.tmp");
  fprintf(stderr, "PASS atomic journal, automatic / supplied / database restore, failed recovery "
                  "retention, corruption\n");
  return 0;
} catch (const std::exception &e) {
  fprintf(stderr, "FAIL %s\n", e.what());
  return 1;
}
