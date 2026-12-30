#pragma once
#include "topology.h"
#include "virtual.h"
#include "asking.h"
#include "Live.h"

namespace ccd {
inline bool canKeepRate(UINT screenHz, UINT streamHz) {
  return screenHz >= streamHz;
}

// A kept display is usable as it stands only if it is still primary and
// Windows hasn't brought another monitor back (or taken one away).
inline bool readyForCapture(const Config &active, const Config &original, const Name &target, bool isolated) {
  return (isolated ? active.names.size() == 1 :
                     active.names.size() == original.names.size() + 1 && active.contains(original)) &&
         active.names[active.primary()] == target;
}

struct Guard {
  Name key = L"Local\\LaminarGuard" + std::to_wstring(GetCurrentProcessId());
  Watch watch{key, true};
  Handle done{CreateEventW(nullptr, TRUE, FALSE, (key + L"Done").c_str())};
  HANDLE process = nullptr;
  POINT cursor{};
  bool cursorOnly;
  explicit Guard(bool physicalControl = false) : cursorOnly(physicalControl) {
    Handle ready(CreateEventW(nullptr, TRUE, FALSE, (key + L"Ready").c_str()));
    wchar_t path[32768];
    auto n = GetModuleFileNameW(nullptr, path, 32768);
    require(n && n < 32768, "Guard path");
    auto exe = Name(path).substr(0, Name(path).rfind(L'\\') + 1) + L"laminar-guard.exe";
    Name cmd = L"\"" + exe + L"\" " + std::to_wstring(GetCurrentProcessId());
    // PC-screen control changes the pointer without a display transaction.
    if (cursorOnly) {
      require(GetCursorPos(&cursor), "Cursor position");
      cmd += L" " + std::to_wstring(cursor.x) + L" " + std::to_wstring(cursor.y);
    }
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};
    require(CreateProcessW(exe.c_str(), cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW,
                           nullptr, nullptr, &si, &pi),
            "Missing laminar-guard.exe");
    CloseHandle(pi.hThread);
    HANDLE events[] = {pi.hProcess, ready.value};
    if (WaitForMultipleObjects(2, events, FALSE, 3000) != WAIT_OBJECT_0 + 1) {
      SetEvent(done.value);
      CloseHandle(pi.hProcess);
      throw std::runtime_error("Guard did not acknowledge");
    }
    process = pi.hProcess;
  }
  void check() const { require(WaitForSingleObject(process, 0) == WAIT_TIMEOUT, "Guard stopped"); }
  ~Guard() {
    if (cursorOnly)
      window_placement::restoreCursor(cursor);
    SetEvent(done.value);
    WaitForSingleObject(process, 2000);
    CloseHandle(process);
  }
};

// Construct and destroy on the session thread. The attach worker has
// exclusive access until its future is joined. Keep both leases owned
// here through failures in any part of a handover.
class Transaction {
  Lock lock;
  Journal journal{Journal::location()};
  Config original = query();
  Guard guard;
  // `spare`: with Exclusive display, the one of the size before. It stays connected but off.
  // Taking it away makes Windows turn the real monitors on once more, 2.3 s of each change
  // (24 Dec 2026), and a viewer that goes back to that size, as from full screen to its
  // window, has it at once.
  std::unique_ptr<virtual_display::Lease> current, pending, spare;
  Config alone, spareAlone; // how each of the two stands alone
  UINT last[3] = {};
  GUID mode{};
  bool finished = false;
  bool isolated = false;
  std::atomic<bool> left = false;
  // For stayAlone(): how often it may still, when it looks next, since when nothing else is on.
  int tries = 0;
  ULONGLONG look = 0, quiet = 0;
  bool refused = false;

  DWORD only;
  void attached(const Config &active, bool placed = true, bool corrected = false, bool first = false) {
    Desktop desk;
    journal.load(&desk);
    // Two changes of the layout in a row can leave a window on the monitor beside its own.
    if (placed && corrected && !isolated)
      desk.keep(original, active, first);
    // A viewer that came back must not make the place a person chose the one to start from.
    for (auto &w : desk.windows)
      if ((placed || !w.attached.relative.length) && w.alive())
        w.attached = Desktop::locate(w.hwnd, original, active);
    journal.save(original, desk, true);
  }

  // Refused with 31 while Windows still arranges a display that just came (24 Dec 2026).
  // Asked again for 1.5 s.
  template <class F> bool patiently(F work) {
    for (int i = 0; i < 15; ++i) {
      if (attempt(work))
        return true;
      guard.check();
      Sleep(100);
    }
    return false;
  }

public:
  explicit Transaction(DWORD onlyWindowsOf = 0) : only(onlyWindowsOf) {
    original.log("Before attachment");
    guard.check();
    Desktop desk;
    desktop_icons::keep(); // before any display changes
    try {
      desk.capture(original, original, only);
      if (!only)
        desk.hasCursor = GetCursorPos(&desk.cursor);
      journal.save(original, desk);
      require(journal.load().matches(original), "Journal readback");
    } catch (...) {
      Stay{}.settle(); // keep() above has called off the last session's
      throw;
    }
    Stay{}.keep();
  }
  // The shepherd can encounter windows first opened during the session.
  void remember(HWND w, const Config &active) {
    Desktop desk;
    journal.load(&desk);
    if (desk.remember(w, original, active)) {
      desk.windows.back().attached = desk.windows.back().home;
      journal.save(original, desk, true);
    }
  }
  // The viewer of the attach that runs has left (true), or one waits for the next.
  void leave(bool gone) { left = gone; }
  // Whether the kept display stands alone (the real monitors are off).
  bool isolation() const { return isolated; }
  // Whether the kept display is gone, as after the PC stood still for longer than its lease.
  bool lost() const { return current && current->gone(); }
  UINT screenHz() const { return last[2]; }
  auto primarySize() const { return original.source(original.primary()); }
  // The current display's monitor as Windows lists it now, or none.
  HMONITOR monitorNow() const { return current ? current->monitorNow(last[0], last[1], last[2]) : nullptr; }
  // Read only. Even a same-mode attach can put the display alone again.
  HMONITOR kept(const GUID &id, UINT w, UINT h, UINT streamHz, bool onlyPhone) const {
    if (!current || isolated != onlyPhone || !canKeepRate(screenHz(), streamHz) || !current->shows(id))
      return nullptr;
    HMONITOR monitor = nullptr;
    attempt([&] {
      guard.check();
      auto c = query();
      if (readyForCapture(c, original, current->name(c), isolated))
        monitor = current->monitorNow(w, h, screenHz());
    });
    return monitor;
  }
  HMONITOR attach(const GUID &id, UINT w, UINT h, UINT hz, bool makePrimary,
                  bool onlyPhone = false) {
    last[0] = w, last[1] = h, last[2] = hz;
    tries = 5, quiet = 0, refused = false;
    require(!onlyPhone || makePrimary, "Isolation requires the virtual primary");
    require(!current || isolated == onlyPhone, "Disconnect before changing isolation");
    guard.check();
    Name replacement;
    Config on; // before a new display
    bool removed = false;
    bool placed = false; // a new display came, rather than a viewer back to the one there is
    if (!current || !IsEqualGUID(id, mode)) {
      if (current) {
        journal.beforeChange();
        Desktop desk;
        journal.load(&desk);
        desk.capture(original, query(), only);
        journal.save(original, desk, true);
      }
      // Windows neither gains nor loses a display then.
      if (spare && spare->shows(id) &&
          patiently([&] { submit(reactivated(spareAlone, query(QDC_ALL_PATHS)), true); })) {
        std::swap(current, spare);
        std::swap(alone, spareAlone);
        mode = id;
      }
    }
    if (!current || !IsEqualGUID(id, mode)) {
      removed = bool(spare);
      spare.reset();
      pending = virtual_display::Lease::open();
      require(bool(pending), "Virtual display unavailable");
      auto slots = guard.watch.slots;
      require(!slots[0].active || !slots[1].active, "Unreleased virtual display");
      pending->identity(id, slots[slots[0].active ? 1 : 0]);
      attempt([&] { on = query(); });
      Config c;
      auto monitor = pending->attach(w, h, hz, isolated ? alone : original, !isolated, c,
                                     onlyPhone ? nullptr : &on, left);
      c.log("After attachment");
      auto name = pending->name(c);
      require(!original.containsTarget(name), "Refusing original target");
      guard.check();
      if (!makePrimary) {
        // The diagnostic probe and reel stay extended, but receive the
        // same journal, guard and verified removal as desktop sessions.
        require(c.primary() != c.index(name), "Diagnostic target became primary");
        current = std::move(pending);
        attached(c);
        return monitor;
      }
      if (onlyPhone) {
        // If not, the session ends and finish() puts the monitors back.
        require(patiently([&] {
                  // Can they come back? After a change of size they are off already.
                  if (!current) submit(reactivated(original, query(QDC_ALL_PATHS)), false);
                  c = query(); // as it stands now
                  c = c.single(c.index(name));
                  isolated = true; // from here on the monitors may be off
                  submit(c, true);
                }),
                "Windows doesn't put the virtual display alone");
        guard.check();
      } else {
        require(patiently([&] { promote(name); }), "Windows doesn't make the virtual display the main one");
      }
      pending->resolvePrimary(w, h, hz);
      if (current)
        replacement = name;
      if (onlyPhone) {
        spare = std::move(current);
        spareAlone = std::exchange(alone, c);
      }
      current = std::move(pending); // Only now may the previous target go away.
      placed = true;
      mode = id;
    }
    // Windows answers the removal of the previous target 0.7 s later, by bringing
    // the physical monitors back: new windows then open there, unseen (24 Dec 2026, a Mac
    // viewer that asked for two sizes at its start). So after one was taken away the display has
    // to stand alone for a while before it counts, and is put alone again if it doesn't. Today that is
    // only a third size, whose display is asked for in the same moment: the answers came as one,
    // before the display stood alone (5 of 5).
    int again = isolated ? 3 : 0;
    ULONGLONG since = 0;
    virtual_display::Projection projection{current->display(), w, h, hz, !isolated};
    bool handover = !replacement.empty();
    // Beside the monitors, Windows answers with the layout it remembers, if that is another one.
    ULONGLONG settled = isolated ? (removed ? 500 : 0) : handover && current->requested() ? 1000 : 0;
    ULONGLONG next = 0;
    int moves = 0;
    bool told = false;
    for (int i = 0; i < 120; ++i) {
      Config c;
      if (!attempt([&] { c = query(); })) {
        Sleep(50);
        continue;
      }
      // A remembered projection can leave no separate source to put alone or promote, and
      // Windows can turn on a monitor that was off.
      auto j = projection.target.find(c);
      bool stranger = projection.stranger(c, original, isolated ? Config{} : on);
      bool wrong = j == c.paths.size() || c.duplicated(j) || (!isolated && (stranger || !c.contains(original)));
      // Gone back to other places or rates. Not worth the session: after three requests it goes on.
      bool moved = !wrong && handover && !isolated && !c.arranged(original);
      if (moved && (moves >= 3 || projection.requests >= 3 || projection.result == ERROR_ACCESS_DENIED)) {
        if (!std::exchange(told, true)) c.log("Monitors not as they were");
        moved = false;
      }
      if ((isolated || handover) && (wrong || moved)) {
        since = 0;
        check();
        auto now = GetTickCount64();
        if (!next) next = now + 500;
        if (now >= next && projection.requests < 3) {
          next = now + 500;
          attempt([&] { projection.request(isolated ? alone : original, true); });
          if (moved) ++moves, settled = 1000; // does it stay?
        }
        Sleep(50);
        continue;
      }
      next = 0;
      // The same for a display kept from the session before.
      // It lists all of them. After a handover, one of them is enough: they answer one by one.
      // The spare one may be on, too, if Windows turned on all there is.
      bool back = c.names.size() > original.names.size() && c.contains(original);
      if (spare && !back)
        back = c.containsTarget(spareAlone.names.at(0));
      back |= isolated && stranger;
      if (settled && !back)
        for (auto &n : c.names)
          back |= original.containsTarget(n);
      if (again && back && (settled || i >= 4)) {
        since = 0;
        c.log("Monitors back beside the virtual display");
        check();
        // A refusal costs none of the tries: the loop looks again, as often as it goes round.
        if (attempt([&] { submit(c.single(c.index(current->name(c))), true); }))
          --again;
        Sleep(50); // until Windows shows it
        continue;
      }
      if (isolated ? c.names.size() != 1 : settled && c.names[c.primary()] != current->name(c))
        since = 0;
      else if (!since)
        since = GetTickCount64();
      if (GetTickCount64() - since < settled) {
        Sleep(50);
        continue;
      }
      if (isolated ? c.names.size() == 1 :
                     (c.names.size() == original.names.size() + 1 && c.contains(original))) {
        auto name = current->name(c);
        if (c.names[c.primary()] == name) {
          c.log("Ready for capture");
          auto began = live_clock();
          auto result = current->resolvePrimary(w, h, hz);
          auto resolved = live_clock();
          // A viewer that comes back at the same size finds the windows where their owner put them.
          attached(c, placed, projection.requests || current->requested(), !handover);
          // Where the time to capture goes (a frozen picture on 22 Dec 2026
          // came with a short one).
          fprintf(stderr, "Primary resolved in %llu ms, windows noted in %llu ms\n",
                  (unsigned long long)((resolved - began) / 1000000),
                  (unsigned long long)((live_clock() - resolved) / 1000000));
          return result;
        }
        // Removing the previous target can reload the physical primary.
        // Reassert only the verified replacement, once, then query again.
        if (name == replacement) {
          c.log("Primary reset after handover");
          check();
          promote(name);
          replacement.clear();
          continue;
        }
      }
      Sleep(50);
    }
    if (Config c; attempt([&] { c = query(); })) {
      c.log("Not ready for capture");
      if (next || projection.requests) projection.log("Giving up", c);
      else note("wanted %zu with %ls\n", isolated ? size_t(1) : original.names.size() + 1, current->name(c).c_str());
    }
    throw std::runtime_error("Unstable virtual primary");
  }
  void check() const {
    guard.check();
    current->check();
  }
  // Windows can turn the other displays on again once this one stands alone: a game leaving
  // exclusive full screen did, 1 s after a change of size, and was then on a monitor the viewer
  // doesn't see (Cyberpunk, 25 Dec 2026). Called all the time. Five times at most, until it has
  // stood alone for a minute, so it doesn't fight somebody who wants them on.
  void stayAlone() {
    auto now = GetTickCount64();
    if (!isolated || !current || now < look)
      return;
    look = now + 100;
    if (GetSystemMetrics(SM_CMONITORS) < 2) {
      if (!quiet)
        quiet = now;
      if (now - quiet > 60000)
        tries = 5;
      return;
    }
    quiet = 0;
    if (!tries || askingNow())
      return;
    look = now + 1000;
    try {
      if (!refused)
        query().log("Other displays came on, putting the viewer's alone again");
      submit(reactivated(alone, query(QDC_ALL_PATHS)), true, refused);
      refused = false;
      --tries;
    } catch (const std::exception &e) { // as while a permission prompt is up: costs none of the tries
      if (!refused)
        fprintf(stderr, "Not yet: %s\n", e.what());
      refused = true;
    }
  }
  bool finish() noexcept {
    finished = true;
    attempt([&] { journal.beforeChange(); });
    attempt([&] { guard.watch.restorePrimary(original); });
    pending.reset();
    current.reset();
    spare.reset();
    System system;
    return attempt([&] { restore(journal, system, true); });
  }
  // After finish() failed: try putting the saved layout back once more.
  bool restoreAgain() noexcept {
    attempt([&] { guard.watch.restorePrimary(original); });
    System system;
    return attempt([&] { restore(journal, system, true); });
  }
  ~Transaction() {
    if (!finished)
      finish();
  }
};
} // namespace ccd
