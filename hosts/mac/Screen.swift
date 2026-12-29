import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CryptoKit
import IOKit.pwr_mgt

// The Mac at the viewer's size. For a session the real displays become mirrors
// of a virtual one, so the menu bar, Dock and every window are on the display
// the viewer sees, and someone at the Mac sees the same desktop, scaled, or
// black if the viewer asked to be the only one.
//
// A child process does all of it. It owns the virtual display, so macOS takes
// that display away when the child ends, however it ends. It outlives a crashed
// host for as long as putting everything back takes. What to put back is on
// disk before anything changes, so the next host can finish an interrupted job.

struct ScreenSize: Codable, Equatable {
  var width: Int, height: Int  // pixels
  var scale = 1
  var hz = 60
  var dark = false  // black for whoever is at the Mac
}

struct DisplayState: Codable, Equatable {
  var id: UInt32
  var uuid: String  // ids can change across restarts, this doesn't
  var x: Int32, y: Int32
  var width: Int, height: Int, pixelWidth: Int, pixelHeight: Int
  var hz: Double
  var mirrors = ""  // the uuid of the display this one repeats
  var desktop: CGSize?  // bounds in points, absent in older records

  func sameMode(_ o: DisplayState) -> Bool {
    (width, height, pixelWidth, pixelHeight) == (o.width, o.height, o.pixelWidth, o.pixelHeight)
      && abs(hz - o.hz) < 0.5
  }
}

enum DisplayChange: Equatable {
  case mirror(UInt32, of: UInt32)  // of 0: on its own
  case mode(UInt32, DisplayState)
  case origin(UInt32, x: Int32, y: Int32)
}

/// Makes every other display repeat `id`. Nothing to do is also the answer when
/// macOS mirrored them itself, as 27.2 does for a set of displays it hasn't met.
func sharing(_ now: [DisplayState], _ id: UInt32) -> [DisplayChange] {
  guard let ours = now.first(where: { $0.id == id }) else { return [] }
  return (ours.mirrors.isEmpty ? [] : [.mirror(id, of: 0)])
    + now.filter { $0.id != id && $0.mirrors != ours.uuid }.map { .mirror($0.id, of: id) }
}

/// One for all viewers: macOS keeps each until its displays would sleep, which can be never.
@MainActor private var arrival = IOPMAssertionID(0)

/// A Mac left alone turns its displays off, a locked one after about a minute.
/// Then there is no screen to capture and none can be made. This wakes them as a
/// key press there would, and waits until one is on. False: still off. Local,
/// because parts of the Mac may stay at a lower power level for a remote user
/// (IOPMLib.h). On one Mac they were on again within the usual time to a first
/// picture, 1.1 to 1.6 s. The key press always goes out: a display that slept
/// beside our virtual one counts as awake once that one is gone, and stays dark.
@MainActor func wakeDisplays(
  seconds: Double = 5, asleep: () -> Bool = { CGDisplayIsAsleep(CGMainDisplayID()) != 0 },
  wake: @MainActor () -> Void = {
    IOPMAssertionDeclareUserActivity("A viewer is connecting" as CFString, kIOPMUserActiveLocal, &arrival)
  }
) async -> Bool {
  wake()
  let until = Date().addingTimeInterval(seconds)
  while asleep() {
    guard Date() < until else { return false }
    try? await Task.sleep(nanoseconds: 50_000_000)
  }
  return true
}

/// What it takes to get from `now` back to `saved`. A display that has been
/// unplugged since is left out.
func returning(_ saved: [DisplayState], _ now: [DisplayState]) -> [DisplayChange] {
  saved.flatMap { old -> [DisplayChange] in
    guard let d = now.first(where: { $0.uuid == old.uuid }) else { return [] }
    let source = now.first { $0.uuid == old.mirrors }
    var changes: [DisplayChange] = []
    if d.mirrors != (source?.uuid ?? "") { changes.append(.mirror(d.id, of: source?.id ?? 0)) }
    if !d.sameMode(old) { changes.append(.mode(d.id, old)) }
    if source == nil, (d.x, d.y) != (old.x, old.y) { changes.append(.origin(d.id, x: old.x, y: old.y)) }
    return changes
  }
}

struct WindowPlace: Codable, Equatable {
  var pid: Int32
  var started: Double  // a process id can be used again
  var title: String  // a hash, never the title
  var frame: CGRect
}

struct ScreenRecord: Codable, Equatable {
  var displays: [DisplayState]
  var windows: [WindowPlace]
}

@MainActor protocol DisplayControl: AnyObject {
  func all() -> [DisplayState]
  func apply(_ changes: [DisplayChange]) -> Bool
  /// Makes or resizes the virtual display. 0 when macOS refuses.
  func create(_ size: ScreenSize) -> UInt32
  func select(_ id: UInt32, _ size: ScreenSize)
  func remove()
  /// The real displays that repeat the virtual one turn black, or all are
  /// normal again. macOS forgets the black when this process ends.
  func black(_ on: Bool)
}

@MainActor protocol WindowControl: AnyObject {
  func places() -> [WindowPlace]
  /// Says how it went, for the log.
  func put(_ places: [WindowPlace]) -> String
}

/// The record on disk. Held locked by the process that is changing the screen.
final class ScreenJournal {
  let url: URL
  private var lock: Int32 = -1
  init(_ url: URL) { self.url = url }
  static var standard: ScreenJournal {
    ScreenJournal(FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent("Library/Application Support/Laminar/screen.json"))
  }
  /// Waits for another process that is still putting the screen back.
  func hold(seconds: Double) -> Bool {
    guard lock < 0 else { return true }
    try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    let fd = open(url.path + ".lock", O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
    guard fd >= 0 else { return false }
    let until = Date().addingTimeInterval(seconds)
    while flock(fd, LOCK_EX | LOCK_NB) != 0 {
      guard Date() < until else { close(fd); return false }
      usleep(50_000)
    }
    lock = fd
    return true
  }
  func save(_ record: ScreenRecord) throws {
    try JSONEncoder().encode(record).write(to: url, options: .atomic)
  }
  func load() -> ScreenRecord? {
    (try? Data(contentsOf: url)).flatMap { try? JSONDecoder().decode(ScreenRecord.self, from: $0) }
  }
  /// There is a record, and it can't be read.
  var broken: Bool { FileManager.default.fileExists(atPath: url.path) && load() == nil }
  func clear() { try? FileManager.default.removeItem(at: url) }
}

/// Keeps the real displays black. macOS drops the black on its own now and then
/// (another layout, waking up), so `renew` runs every second.
@MainActor final class ScreenVeil {
  let displays: DisplayControl
  /// The lock screen or another person's desktop: whoever is there must see it.
  var needed: () -> Bool = { false }
  private(set) var on = false
  private var wanted = false, lifted = false

  init(_ displays: DisplayControl) { self.displays = displays }
  func want(_ dark: Bool) { wanted = dark; renew() }
  /// Someone at the Mac wants to see. It stays that way until the session ends.
  func lift() { lifted = true; renew() }
  func renew() {
    let dark = wanted && !lifted && !needed()
    if dark || on { displays.black(dark) }
    on = dark
  }
}

/// Ends this process when its main thread stops for 5 s while the screen is
/// black, and with it everything macOS did for this process.
final class ScreenWatch: @unchecked Sendable {
  private let lock = NSLock()
  private var last = CACurrentMediaTime(), dark = false
  @MainActor func beat(_ dark: Bool) { lock.withLock { (last, self.dark) = (CACurrentMediaTime(), dark) } }
  func start(seconds: Double = 5) {
    Thread.detachNewThread { [self] in
      while true {
        usleep(500_000)
        guard lock.withLock({ dark && CACurrentMediaTime() - last > seconds }) else { continue }
        _exit(4)
      }
    }
  }
}

@MainActor final class ScreenKeeper {
  enum Failure: Error { case record, create, settle }
  let displays: DisplayControl
  let windows: WindowControl
  let journal: ScreenJournal
  /// Seconds. Tests replace it with a clock of their own.
  var pause: (Double) async -> Void = { try? await Task.sleep(nanoseconds: UInt64($0 * 1e9)) }
  private(set) var record: ScreenRecord?
  private var virtual = ""
  private let tick = 0.02, again = 25  // look every 20 ms, ask again after 500

  init(_ displays: DisplayControl, _ windows: WindowControl, _ journal: ScreenJournal) {
    (self.displays, self.windows, self.journal) = (displays, windows, journal)
  }

  /// Writes down how things are now. If an earlier session's displays never
  /// went back, theirs are still the ones to return to.
  func remember() throws {
    let new = ScreenRecord(displays: journal.load()?.displays ?? displays.all(), windows: windows.places())
    guard !new.displays.isEmpty else { throw Failure.record }
    try journal.save(new)
    guard journal.load() == new else { throw Failure.record }
    record = new
  }

  /// The virtual display at this size with every other display repeating it.
  func show(_ size: ScreenSize) async throws -> DisplayState {
    let began = CACurrentMediaTime()
    var steps = "", last = ""
    // What the wait was for, in the log: the session can't start before.
    func step(_ name: String) {
      if name != last { steps += String(format: " %@ %.0f,", name, (CACurrentMediaTime() - began) * 1000) }
      last = name
    }
    defer { screenLog("\(size.width)x\(size.height), ms:\(steps) done \(Int((CACurrentMediaTime() - began) * 1000))") }
    if record == nil { try remember() }
    step("windows")
    let id = displays.create(size)
    step("made")
    guard id != 0 else { throw Failure.create }
    var steady = 0, asked = 0, applied = -again, nudges = 0, nudged = -again
    for turn in 0..<200 {
      let now = displays.all()
      if let ours = now.first(where: { $0.id == id }) {
        virtual = ours.uuid
        let fits = (ours.pixelWidth, ours.pixelHeight) == (size.width, size.height)
          && ours.width * size.scale == size.width
        // A second at the asked rate, then 60 Hz is good enough.
        let fast = ours.hz == 0 || ours.hz > Double(size.hz) - 1 || turn >= 50
        let changes = sharing(now, id)
        if fits && fast && changes.isEmpty {
          // After a resize a mirror can keep the old desktop's bounds, and macOS then
          // draws the Dock below the picture. Choosing the mode again repairs it.
          // Two tries, and after 3 s in all the display is good enough as it is.
          let stale = now.contains { $0.mirrors == ours.uuid && $0.desktop != ours.desktop }
          if stale && turn < 150 && (nudges < 2 || turn - nudged < again) {
            step("bounds")
            steady = 0
            if turn - nudged >= again {
              displays.select(id, size)
              (nudges, nudged) = (nudges + 1, turn)
            }
          } else {
            step("right")
            steady += 1
            if steady == 3 {
              if stale { screenLog("mirror bounds still differ, using the display anyway") }
              return ours
            }
          }
        } else {
          step(!fits ? "size" : !fast ? "rate" : "mirror")
          steady = 0
          if !changes.isEmpty && turn - applied >= again {
            _ = displays.apply(changes)
            applied = turn
          } else if !(fits && fast) && turn - asked >= (asked == 0 ? 5 : again) {
            // macOS doesn't always pick the only mode there is: 2560x1440 came up
            // in another one every time. It takes 0.4 s to change, so ask early.
            displays.select(id, size)
            asked = turn
          }
        }
      }
      await pause(tick)
    }
    throw Failure.settle
  }

  /// False when the virtual display won't go. Only ending this process helps then.
  func remove() async -> Bool {
    displays.remove()
    for _ in 0..<150 {
      if virtual.isEmpty || !displays.all().contains(where: { $0.uuid == virtual }) { return true }
      await pause(tick)
    }
    return false
  }

  /// The real displays and the windows as they were. Safe to do twice.
  func putBack() async -> Bool {
    guard let record = record ?? journal.load() else { return true }
    var steady = 0
    for turn in 0..<400 {
      let now = displays.all()
      let changes = returning(record.displays, now)
      // Between two layouts macOS can list some displays or none. After 3 s
      // a missing one has been unplugged.
      let whole = record.displays.allSatisfy { d in now.contains { $0.uuid == d.uuid } }
      if changes.isEmpty && !now.isEmpty && (whole || turn >= 150) {
        steady += 1
        if steady == 5 { break }
      } else {
        steady = 0
        // macOS undoes its own changes first. Help only if it hasn't.
        if turn % again == again - 1 { _ = displays.apply(changes) }
      }
      await pause(tick)
    }
    screenLog("displays \(steady == 5 ? "back" : "not all back"), \(record.windows.count) windows known, \(windows.put(record.windows))")
    guard steady == 5 else { return false }
    journal.clear()
    self.record = nil
    return true
  }
}

func screenLog(_ text: String) { FileHandle.standardError.write(Data("Screen: \(text)\n".utf8)) }

// The real thing.

@MainActor final class SystemDisplays: DisplayControl {
  private var virtual: UInt32 = 0
  private func uuid(_ id: UInt32) -> String {
    guard id != 0, let u = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue() else { return "" }
    return CFUUIDCreateString(nil, u) as String
  }
  func all() -> [DisplayState] {
    var ids = [CGDirectDisplayID](repeating: 0, count: 32), n: UInt32 = 0
    guard CGGetOnlineDisplayList(32, &ids, &n) == .success else { return [] }
    return ids.prefix(Int(n)).compactMap { id in
      guard let m = CGDisplayCopyDisplayMode(id) else { return nil }
      let bounds = CGDisplayBounds(id)
      return DisplayState(id: id, uuid: uuid(id), x: Int32(bounds.minX), y: Int32(bounds.minY),
        width: m.width, height: m.height, pixelWidth: m.pixelWidth, pixelHeight: m.pixelHeight,
        hz: m.refreshRate, mirrors: uuid(CGDisplayMirrorsDisplay(id)), desktop: bounds.size)
    }
  }
  private func modes(_ id: UInt32) -> [CGDisplayMode] {
    // With the 2x modes, which macOS leaves out otherwise.
    let all = [kCGDisplayShowDuplicateLowResolutionModes: kCFBooleanTrue] as CFDictionary
    return CGDisplayCopyAllDisplayModes(id, all) as? [CGDisplayMode] ?? []
  }
  func apply(_ changes: [DisplayChange]) -> Bool {
    var config: CGDisplayConfigRef?
    guard CGBeginDisplayConfiguration(&config) == .success else { return false }
    for change in changes {
      switch change {
      case .mirror(let id, let source): CGConfigureDisplayMirrorOfDisplay(config, id, source)
      case .origin(let id, let x, let y): CGConfigureDisplayOrigin(config, id, x, y)
      case .mode(let id, let old):
        if let m = modes(id).first(where: {
          ($0.width, $0.height, $0.pixelWidth, $0.pixelHeight) == (old.width, old.height, old.pixelWidth, old.pixelHeight)
            && abs($0.refreshRate - old.hz) < 0.5
        }) { CGConfigureDisplayWithDisplayMode(config, id, m, nil) }
      }
    }
    // When the displays match in size, macOS briefly drops app-only mirroring
    // and brings the desktop in front of the full-screen app.
    let result = CGCompleteDisplayConfiguration(config, .forSession)
    screenLog("\(changes.count) display changes, result \(result.rawValue)")
    return result == .success
  }
  func create(_ size: ScreenSize) -> UInt32 {
    virtual = configureDisplay(UInt32(size.width), UInt32(size.height), UInt32(size.scale), UInt32(size.hz), 2)
    return virtual
  }
  func select(_ id: UInt32, _ size: ScreenSize) {
    let fit = modes(id).filter {
      ($0.pixelWidth, $0.pixelHeight) == (size.width, size.height) && $0.width * size.scale == size.width
    }
    guard let best = fit.min(by: { abs($0.refreshRate - Double(size.hz)) < abs($1.refreshRate - Double(size.hz)) })
    else { return }
    // After a display is plugged in, CGDisplaySetDisplayMode reports success but macOS keeps the remembered size.
    // macOS takes a configuration, but one that lasts until logout makes it forget mirroring.
    var config: CGDisplayConfigRef?
    guard CGBeginDisplayConfiguration(&config) == .success else { return }
    var result = CGConfigureDisplayWithDisplayMode(config, id, best, nil)
    if result == .success {
      result = CGCompleteDisplayConfiguration(config, .forAppOnly)
    } else {
      CGCancelDisplayConfiguration(config)
    }
    screenLog("select \(best.pixelWidth)x\(best.pixelHeight) \(best.refreshRate) Hz: \(result.rawValue)")
  }
  func remove() { releaseDisplay() }
  private var bright = false
  func black(_ on: Bool) {
    guard on else { bright = false; return CGDisplayRestoreColorSyncSettings() }
    let now = all()
    guard let ours = now.first(where: { $0.id == virtual }) else { return }
    for d in now where d.id != ours.id && d.mirrors == ours.uuid { Self.blacken(d.id) }
    // Asked again every second. The log says when macOS doesn't do it.
    let lit = now.contains { $0.id != ours.id && !Self.isBlack($0.id) }
    if lit != bright { screenLog(lit ? "a display here is NOT black" : "the displays here are black again") }
    bright = lit
  }
  @discardableResult static func blacken(_ id: UInt32) -> CGError {
    let zero: [CGGammaValue] = [0, 0]
    return CGSetDisplayTransferByTable(id, 2, zero, zero, zero)
  }
  static func isBlack(_ id: UInt32) -> Bool {
    var r = [CGGammaValue](repeating: 1, count: 1024), g = r, b = r, n: UInt32 = 0
    return CGGetDisplayTransferByTable(id, 1024, &r, &g, &b, &n) == .success && n > 0
      && (r + g + b).enumerated().allSatisfy { $0.offset % 1024 >= Int(n) || $0.element < 0.01 }
  }
}

/// Through the accessibility calls, whose permission the host needs for control anyway. Without it
/// the windows stay where macOS leaves them.
@MainActor final class SystemWindows: WindowControl {
  private var known: [(WindowPlace, AXUIElement)] = []

  nonisolated private static func value(_ e: AXUIElement, _ key: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, key as CFString, &v) == .success ? v : nil
  }
  nonisolated private static func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = value(e, kAXPositionAttribute), CFGetTypeID(p) == AXValueGetTypeID(),
      let s = value(e, kAXSizeAttribute), CFGetTypeID(s) == AXValueGetTypeID() else { return nil }
    var r = CGRect.zero
    guard AXValueGetValue(p as! AXValue, .cgPoint, &r.origin), AXValueGetValue(s as! AXValue, .cgSize, &r.size)
    else { return nil }
    return r
  }
  /// Every ordinary window, asking all apps at once: one that hangs costs 0.3 s.
  private static func list() -> [(WindowPlace, AXUIElement)] {
    guard AXIsProcessTrusted() else { screenLog("no permission to control apps, so windows stay where macOS puts them"); return [] }
    // Notification Center covers the whole screen while a notification shows,
    // and the menu bar has a strip of its own. macOS places both itself.
    let system = ["com.apple.notificationcenterui", "com.apple.MenuBarAgent"]
    let apps = NSWorkspace.shared.runningApplications
      .filter { $0.activationPolicy != .prohibited && !system.contains($0.bundleIdentifier ?? "") }
      .map { ($0.processIdentifier, $0.launchDate?.timeIntervalSince1970 ?? 0) }
    let lock = NSLock()
    nonisolated(unsafe) var found: [(WindowPlace, AXUIElement)] = []
    DispatchQueue.concurrentPerform(iterations: apps.count) { i in
      let (pid, started) = apps[i]
      let app = AXUIElementCreateApplication(pid)
      AXUIElementSetMessagingTimeout(app, 0.3)
      for w in value(app, kAXWindowsAttribute) as? [AXUIElement] ?? [] {
        AXUIElementSetMessagingTimeout(w, 0.3)
        // Finder lists the desktop itself, which isn't a window.
        guard value(w, kAXRoleAttribute) as? String == kAXWindowRole else { continue }
        // Full screen is a Space of its own, and a minimized window has no place.
        if value(w, "AXFullScreen") as? Bool == true || value(w, kAXMinimizedAttribute) as? Bool == true { continue }
        guard let frame = frame(w) else { continue }
        let title = value(w, kAXTitleAttribute) as? String ?? ""
        let hash = SHA256.hash(data: Data(title.utf8)).prefix(8).map { String(format: "%02x", $0) }.joined()
        lock.withLock { found.append((WindowPlace(pid: pid, started: started, title: hash, frame: frame), w)) }
      }
    }
    return found
  }
  #if FIXTURE
    /// Which windows would count as not put back, without moving any. No names or titles.
    func check() {
      for a in NSWorkspace.shared.runningApplications where a.activationPolicy != .prohibited {
        let began = CACurrentMediaTime(), app = AXUIElementCreateApplication(a.processIdentifier)
        AXUIElementSetMessagingTimeout(app, 0.3)
        var v: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
        let ms = (CACurrentMediaTime() - began) * 1000
        if ms > 20 { print("slow", a.bundleIdentifier ?? "-", Int(ms), "ms, result", result.rawValue) }
      }
      for _ in 0..<3 {
        let began = CACurrentMediaTime()
        known = Self.list()
        print("list", known.count, "windows in", Int((CACurrentMediaTime() - began) * 1000), "ms")
      }
      sleep(1)
      for (place, w) in known {
        var role: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(w, kAXRoleAttribute as CFString, &role)
        var can: DarwinBoolean = false
        AXUIElementIsAttributeSettable(w, kAXPositionAttribute as CFString, &can)
        print(result.rawValue, role as? String ?? "-", Self.value(w, kAXSubroleAttribute) as? String ?? "-",
          "can move \(can)", place.frame, Self.frame(w) == place.frame ? "same" : "changed")
      }
    }
  #endif
  func places() -> [WindowPlace] {
    known = Self.list()
    return known.map(\.0)
  }
  func put(_ places: [WindowPlace]) -> String {
    // This process saw the windows itself, or has another's record: then a
    // window is its app and title, as long as only one matches.
    let own = !known.isEmpty
    var now = own || places.isEmpty ? known : Self.list()
    var moved = 0, closed = 0, not: [String] = []
    let until = Date().addingTimeInterval(8)
    for old in places {
      let same = now.indices.filter {
        (now[$0].0.pid, now[$0].0.started, now[$0].0.title) == (old.pid, old.started, old.title)
          && (!own || now[$0].0.frame == old.frame)
      }
      guard let i = same.first, own || same.count == 1, Date() < until else { not.append("not found"); continue }
      let window = now.remove(at: i).1
      guard let at = Self.frame(window) else {
        var role: CFTypeRef?
        let result = AXUIElementCopyAttributeValue(window, kAXRoleAttribute as CFString, &role)
        if result == .invalidUIElement { closed += 1 } else { not.append("no answer, \(result.rawValue)") }
        continue
      }
      if at == old.frame { continue }
      // Size is limited by the display it is on, so move, size, then move.
      var p = old.frame.origin, s = old.frame.size
      if let point = AXValueCreate(.cgPoint, &p), let size = AXValueCreate(.cgSize, &s) {
        AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, point)
        AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, size)
        AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, point)
      }
      let after = Self.frame(window)
      if after == old.frame { moved += 1 } else {
        not.append("was \(old.frame), moved to \(at), then \(after.map { "\($0)" } ?? "gone")")
      }
    }
    return "\(moved) moved back, \(closed) closed since, \(not.count) not" + not.map { "; \($0)" }.joined()
  }
}

/// Unlocked, and this person's desktop is the one on the screen.
func screenIsOurs(_ session: [String: Any]?) -> Bool {
  guard let session else { return false }
  return session["CGSSessionScreenIsLocked"] as? Bool != true && session["kCGSSessionOnConsoleKey"] as? Bool != false
}

@MainActor private var screenKey: () -> Void = {}
/// Control-Option-Command-B at the Mac's own keyboard brings the picture back.
@MainActor private func onScreenKey(_ action: @escaping () -> Void) {
  screenKey = action
  var pressed = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
  InstallEventHandler(GetApplicationEventTarget(), { _, _, _ in
    MainActor.assumeIsolated { screenKey() }
    return noErr
  }, 1, &pressed, nil, nil)
  var key: EventHotKeyRef?
  let result = RegisterEventHotKey(UInt32(kVK_ANSI_B), UInt32(controlKey | optionKey | cmdKey),
    EventHotKeyID(signature: 0x4C41_4D42, id: 1), GetApplicationEventTarget(), 0, &key)
  if result != noErr { screenLog("no key for the picture, status \(result)") }
}

/// The child process. A line on stdin is a size to show, the end of stdin means
/// put everything back. It answers each size with one line on stdout.
enum ScreenChild {
  static let argument = "--screen-guard", restore = "--restore-screen"
  static let recovery = [restore, "--if-idle"]

  // Finish putting the screen back even if the host is asked to quit.
  private static func ignoreQuit() {
    for number in [SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGPIPE] { signal(number, SIG_IGN) }
  }

  struct Answer: Codable {
    var display: UInt32
    var hz: Double
    // The real main display, for a viewer that asks for this Mac's own screen.
    var width: Int, height: Int
  }

  /// The arguments are for tests, which have no display of their own.
  @MainActor static func run(
    _ displays: DisplayControl? = nil, _ windows: WindowControl? = nil, _ journal: ScreenJournal = .standard
  ) {
    // A person's shell must not start this by accident.
    var info = stat()
    for fd in [STDIN_FILENO, STDOUT_FILENO] {
      guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFIFO else { return }
    }
    ignoreQuit()
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    let screens = displays ?? SystemDisplays()
    let keeper = ScreenKeeper(screens, windows ?? SystemWindows(), journal)
    // The first question to every app takes the longest. Ask before a viewer comes.
    if windows == nil { _ = keeper.windows.places() }
    let veil = ScreenVeil(screens), watch = ScreenWatch()
    if displays == nil {
      veil.needed = { !screenIsOurs(CGSessionCopyCurrentDictionary() as? [String: Any]) }
    }
    let (sizes, feed) = AsyncStream<ScreenSize>.makeStream()
    Thread.detachNewThread {
      while let line = readLine() {
        if let size = try? JSONDecoder().decode(ScreenSize.self, from: Data(line.utf8)) { feed.yield(size) }
      }
      feed.finish()
      // Never outlive a session by long: a stuck helper would also keep a
      // supervisor from starting the host again.
      sleep(25)
      screenLog("gave up putting the screen back; the next start tries again")
      _exit(3)
    }
    Task { @MainActor in
      var begun = false
      for await size in sizes {
        // Until the first size this process only waits, for hours perhaps, and
        // leaves the screen, its lock and the keys to others.
        if !begun {
          begun = true
          guard journal.hold(seconds: 10) else { screenLog("another host is using the screen"); exit(2) }
          if displays == nil { onScreenKey { veil.lift() } }
          watch.start()
          Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
            MainActor.assumeIsolated { veil.renew(); watch.beat(veil.on) }
          }
          // Someone else's unfinished job comes first.
          if journal.load() != nil, await !keeper.putBack() {
            screenLog("an earlier session's displays aren't back yet; its record stays")
          }
          if journal.broken { screenLog("the record of an earlier session can't be read") }
        }
        var answer = Answer(display: 0, hz: 0, width: 0, height: 0)
        do {
          let ours = try await keeper.show(size)
          answer.display = ours.id
          answer.hz = ours.hz
          veil.want(size.dark)
        } catch {
          veil.want(false)
           screenLog("no virtual display: \(error)") }
        if let main = keeper.record?.displays.first(where: { $0.mirrors.isEmpty && $0.x == 0 && $0.y == 0 }) {
          (answer.width, answer.height) = (main.pixelWidth, main.pixelHeight)
        }
        try? FileHandle.standardOutput.write(contentsOf: JSONEncoder().encode(answer) + Data([10]))
      }
      if !begun { exit(0) }
      veil.want(false)
      if await !keeper.remove() {
        // Ending the process is the sure way to lose the display. Become the
        // one-shot below, which works from the record on disk.
        screenLog("the virtual display stayed, starting over without it")
        let path = Bundle.main.executablePath ?? CommandLine.arguments[0]
        var args = ([path] + recovery).map { strdup($0) } + [nil]
        execv(path, &args)
      }
      exit(await keeper.putBack() ? 0 : 3)
    }
    app.run()
  }

  /// Only a manual restore may end a session that has the screen.
  @MainActor static func restoreNow(onlyIfIdle: Bool = false) {
    if onlyIfIdle { ignoreQuit() }
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    Task { @MainActor in
      let journal = ScreenJournal.standard
      if onlyIfIdle {
        // A new helper may already be putting the screen back.
        guard journal.hold(seconds: 0), journal.load() != nil else { exit(0) }
      } else if !journal.hold(seconds: 0.1) {
        // Its helper puts the screen back as soon as the host is gone.
        let path = Bundle.main.executablePath ?? ""
        for a in NSWorkspace.shared.runningApplications
        where a.executableURL?.path == path && a.processIdentifier != getpid() {
          kill(a.processIdentifier, SIGTERM)
        }
        guard journal.hold(seconds: 30) else { print("The screen is still in use."); exit(1) }
      }
      CGDisplayRestoreColorSyncSettings()
      let keeper = ScreenKeeper(SystemDisplays(), SystemWindows(), journal)
      if journal.broken {
        print("Laminar's note of how the screen was can't be read. Log out and in to reset the screen.")
        exit(1)
      }
      let done = await keeper.putBack()
      print(done ? "The screen is as it was." : "Some displays did not go back. Log out and in to reset them.")
      exit(done ? 0 : 1)
    }
    app.run()
  }
}

#if FIXTURE
  extension ScreenChild {
    static let state = "--screen-state", black = "--screen-black", key = "--screen-key"
    /// For the trial, with its own window in front: the keys that bring the picture back.
    static func press() {
      for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(kVK_ANSI_B), keyDown: down)
        e?.flags = [.maskControl, .maskAlternate, .maskCommand]
        e?.post(tap: .cghidEventTap)
        usleep(30_000)
      }
    }
    /// For the trial: this Mac's displays black until the process is killed,
    /// which someone else has to do.
    @MainActor static func blacken() {
      let app = NSApplication.shared
      app.setActivationPolicy(.prohibited)
      for d in SystemDisplays().all() { print("black", d.id, SystemDisplays.blacken(d.id).rawValue) }
      app.run()
    }
    /// For the trial: how things are, to compare before and after. No titles.
    @MainActor static func printState() {
      let dark = SystemDisplays().all().filter { SystemDisplays.isBlack($0.id) }.count
      let record = ScreenRecord(displays: SystemDisplays().all(), windows: SystemWindows().places().sorted {
        ($0.pid, $0.frame.minX, $0.frame.minY, $0.frame.width) < ($1.pid, $1.frame.minX, $1.frame.minY, $1.frame.width)
      })
      let out = JSONEncoder()
      out.outputFormatting = [.prettyPrinted, .sortedKeys]
      print(String(decoding: try! out.encode(record), as: UTF8.self))
      print("accessibility", AXIsProcessTrusted())
      print("black", dark)
    }
  }
#endif

/// Handing off to the session loop cancels the task. A failed step ends
/// the session itself, even if the display isn't ready yet.
func negotiateDisplay(_ ended: DispatchWorkItem, step: () -> Int32) {
  while !Task.isCancelled && !ended.isCancelled {
    if step() < 0 {
      ended.cancel()
      return
    }
    usleep(500)
  }
}

/// Milliseconds to keep the display after a session, the same on every host.
/// `left` is live_left. A viewer that left on purpose (1): everything goes back
/// at once. One that lost its link or was put away (0) is waited for from its
/// last sign of life, `silent` ago. A takeover (2) or a resize (3) comes back
/// from now. So windows move only once.
func keepScreen(left: Int32, silent: UInt64, keep: UInt64) -> UInt64 {
  if left == 1 { return 0 }
  let wait = left == 0 ? keep - min(silent, keep) : keep
  return wait < 1000 ? 0 : wait
}

/// The host's side of the child.
@MainActor final class SessionScreen {
  private var child: Process?
  private var orders: FileHandle?
  private var answers: FileHandle?
  private var leaving: Task<Void, Never>?
  /// The real main display's pixels while the virtual one stands in for it.
  private(set) var real: (Int, Int)?
  private(set) var active = false

  /// Starting the child takes 0.2 s, so it waits for the first viewer already.
  func prepare() throws {
    if let child, child.isRunning { return }
    let p = Process(), input = Pipe(), output = Pipe()
    p.executableURL = Bundle.main.executableURL
    p.arguments = [ScreenChild.argument]
    p.standardInput = input
    p.standardOutput = output
    try p.run()
    (child, orders, answers) = (p, input.fileHandleForWriting, output.fileHandleForReading)
  }

  func show(_ size: ScreenSize) async throws -> CGDirectDisplayID {
    leaving?.cancel()
    leaving = nil
    if let child, !child.isRunning { await end() }
    let began = CACurrentMediaTime()
    try prepare()
    active = true
    let from = answers!
    try orders!.write(contentsOf: JSONEncoder().encode(size) + Data([10]))
    let line = await Task.detached { () -> Data in
      var line = Data()
      while let byte = try? from.read(upToCount: 1), byte.count == 1, byte[byte.startIndex] != 10 { line += byte }
      return line
    }.value
    guard let a = try? JSONDecoder().decode(ScreenChild.Answer.self, from: line), a.display != 0 else {
      await end()
      throw CocoaError(.featureUnsupported)
    }
    if a.width > 0 { real = (a.width, a.height) }
    print("Screen", size.width, size.height, "scale", size.scale, "hz", a.hz, "in",
      String(format: "%.2f s", CACurrentMediaTime() - began))
    return a.display
  }

  /// Put everything back, unless a viewer returns first.
  func leave(after seconds: Double) {
    guard active, leaving == nil else { return }
    leaving = Task {
      try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9))
      if !Task.isCancelled { leaving = nil; await end() }
    }
  }

  func end() async {
    leaving?.cancel()
    leaving = nil
    guard let child else { return }
    self.child = nil
    active = false
    real = nil
    try? orders?.close()
    while child.isRunning { try? await Task.sleep(nanoseconds: 20_000_000) }
    guard child.terminationReason != .exit || child.terminationStatus != 0 else { return }
    print("Screen helper exited", child.terminationStatus)
    // Session mirroring outlives the helper.
    let restore = Process()
    restore.executableURL = Bundle.main.executableURL
    restore.arguments = ScreenChild.recovery
    do {
      try restore.run()
      while restore.isRunning { try? await Task.sleep(nanoseconds: 20_000_000) }
    } catch { screenLog("could not start screen restore: \(error)") }
  }
}
