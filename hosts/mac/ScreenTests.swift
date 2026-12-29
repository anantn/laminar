// Made-up displays and windows only. Nothing here asks macOS for a display.
import AppKit

private let mainScreen = DisplayState(id: 1, uuid: "main", x: 0, y: 0, width: 1920, height: 1080, pixelWidth: 1920, pixelHeight: 1080, hz: 60)
private let sideScreen = DisplayState(id: 2, uuid: "side", x: 1920, y: -200, width: 1280, height: 1440, pixelWidth: 2560, pixelHeight: 2880, hz: 144)

/// Behaves as macOS is documented or reported to. The file stands in for the
/// window server when two processes look at it.
@MainActor private final class Mac: DisplayControl, WindowControl {
  struct State: Codable {
    var displays: [DisplayState]
    var frames: [CGRect]
  }
  var state: State { didSet { save() } }
  let file: URL?
  var mirrorsByItself = false, refuses120 = false, refusesDisplay = false, refusesChanges = 0
  var reverts = true, stays = false, slow = 0
  var oldDesktop: CGSize?, keepsOldDesktop = false
  var log: [String] = []
  var black = 0  // how often it was asked for, 0 when the picture is back
  private var late: [(Int, () -> Void)] = []
  private var before: [DisplayState] = []

  init(_ displays: [DisplayState], _ frames: [CGRect] = [], file: URL? = nil) {
    state = State(displays: displays, frames: frames)
    self.file = file
    save()
  }
  func save() { if let file { try! JSONEncoder().encode(state).write(to: file, options: .atomic) } }
  func tick() {
    late = late.map { ($0.0 - 1, $0.1) }
    let due = late.filter { $0.0 < 0 }
    late.removeAll { $0.0 < 0 }
    due.forEach { $0.1() }
  }
  private func soon(_ change: @escaping () -> Void) { slow == 0 ? change() : late.append((slow, change)) }
  /// macOS keeps windows on a display that exists, no larger than it.
  private func squeeze() {
    let own = state.displays.filter { $0.mirrors.isEmpty }
    state.frames = state.frames.map { f in
      if own.contains(where: { CGRect(x: Int($0.x), y: Int($0.y), width: $0.width, height: $0.height).contains(f) }) { return f }
      guard let d = own.first(where: { $0.x == 0 && $0.y == 0 }) else { return f }
      return CGRect(x: 10, y: 30, width: min(f.width, CGFloat(d.width - 20)), height: min(f.height, CGFloat(d.height - 40)))
    }
  }

  func all() -> [DisplayState] {
    var now = state.displays
    if let v = now.first(where: { $0.id == 9 }) {
      let desktop = CGSize(width: v.width, height: v.height)
      for i in now.indices where now[i].id == 9 || now[i].mirrors == v.uuid {
        now[i].desktop = desktop
        if now[i].id == 2, let oldDesktop { now[i].desktop = oldDesktop }
      }
    }
    return now
  }
  func create(_ size: ScreenSize) -> UInt32 {
    log.append("create \(size.width)x\(size.height)@\(size.hz)")
    if refusesDisplay { return 0 }
    let hz = refuses120 ? 60 : Double(size.hz)
    soon { [self] in
      var v = state.displays.first { $0.id == 9 }
        ?? DisplayState(id: 9, uuid: "ours", x: 3200, y: 0, width: 0, height: 0, pixelWidth: 0, pixelHeight: 0, hz: 0)
      if !state.displays.contains(where: { $0.id == 9 }) {
        before = state.displays
        if mirrorsByItself { state.displays.indices.forEach { state.displays[$0].mirrors = "ours" }; v.x = 0 }
      }
      (v.width, v.height, v.pixelWidth, v.pixelHeight, v.hz) =
        (size.width / size.scale, size.height / size.scale, size.width, size.height, hz)
      state.displays.removeAll { $0.id == 9 }
      state.displays.append(v)
      squeeze()
    }
    return 9
  }
  func black(_ on: Bool) { black = on ? black + 1 : 0 }
  func select(_ id: UInt32, _ size: ScreenSize) {
    log.append("select")
    if id == 9 && !keepsOldDesktop { oldDesktop = nil }
  }
  func apply(_ changes: [DisplayChange]) -> Bool {
    log.append("apply \(changes)")
    if refusesChanges > 0 { refusesChanges -= 1; return false }
    soon { [self] in
      for change in changes {
        switch change {
        case .mirror(let id, let source):
          let i = state.displays.firstIndex { $0.id == id }!
          state.displays[i].mirrors = state.displays.first { $0.id == source }?.uuid ?? ""
          (state.displays[i].x, state.displays[i].y) = (0, 0)
        case .origin(let id, let x, let y):
          let i = state.displays.firstIndex { $0.id == id }!
          (state.displays[i].x, state.displays[i].y) = (x, y)
        case .mode(let id, let m):
          let i = state.displays.firstIndex { $0.id == id }!
          (state.displays[i].width, state.displays[i].height, state.displays[i].hz) = (m.width, m.height, m.hz)
          (state.displays[i].pixelWidth, state.displays[i].pixelHeight) = (m.pixelWidth, m.pixelHeight)
        }
      }
      if let i = state.displays.firstIndex(where: { $0.id == 9 }), state.displays.contains(where: { $0.mirrors == "ours" }) {
        (state.displays[i].x, state.displays[i].y) = (0, 0)
      }
      squeeze()
    }
    return true
  }
  func remove() {
    log.append("remove")
    if !stays { soon { [self] in gone() } }
  }
  /// The process that made the display ended, or let go of it.
  func gone() {
    guard state.displays.contains(where: { $0.id == 9 }) else { return }
    state.displays.removeAll { $0.id == 9 }
    if reverts { state.displays = before.isEmpty ? [mainScreen] : before } else {
      state.displays.indices.forEach { state.displays[$0].mirrors = ""; state.displays[$0].x += 7; state.displays[$0].hz = 50 }
      state.displays[0].x = 0
    }
    squeeze()
  }

  func places() -> [WindowPlace] {
    state.frames.enumerated().map { WindowPlace(pid: Int32($0.offset), started: 1, title: "t", frame: $0.element) }
  }
  func put(_ places: [WindowPlace]) -> String {
    let moved = places.filter { state.frames[Int($0.pid)] != $0.frame }
    for p in moved { state.frames[Int(p.pid)] = p.frame }
    return "\(moved.count) moved back"
  }
}

@main struct ScreenTests {
  @MainActor static let folder = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-screen-\(getpid())")
  @MainActor static var count = 0
  @MainActor static func journal() -> ScreenJournal {
    count += 1
    let dir = folder.appendingPathComponent("\(count)")
    try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return ScreenJournal(dir.appendingPathComponent("screen.json"))
  }
  static let frames = [CGRect(x: 40, y: 50, width: 1700, height: 900), CGRect(x: 2000, y: 0, width: 800, height: 700)]
  static let duo = ScreenSize(width: 1206, height: 2622, scale: 2, hz: 120), open = ScreenSize(width: 2008, height: 2854, scale: 2, hz: 120)

  @MainActor fileprivate static func session(_ name: String, _ screens: [DisplayState] = [mainScreen, sideScreen], _ set: (Mac) -> Void) async throws {
    let mac = Mac(screens, frames), record = journal()
    set(mac)
    precondition(record.hold(seconds: 0))
    let keeper = ScreenKeeper(mac, mac, record)
    keeper.pause = { _ in mac.tick() }
    let first = try await keeper.show(duo)
    precondition(first.pixelWidth == 1206 && first.width == 603 && first.hz == (mac.refuses120 ? 60 : 120), name)
    precondition(mac.state.displays.allSatisfy { $0.id == 9 || $0.mirrors == "ours" }, name)
    precondition(record.load()?.displays == screens, "\(name): the record is the time before the session")
    let squeezed = mac.state.frames
    precondition(squeezed != frames, name)
    // A fold keeps the display and must not replace the record.
    let second = try await keeper.show(open)
    precondition(second.id == first.id && second.pixelHeight == 2854 && record.load()?.windows.map(\.frame) == frames, name)
    let gone = await keeper.remove()
    precondition(gone, name)
    let back = await keeper.putBack()
    precondition(back && mac.state.displays == screens && mac.state.frames == frames && record.load() == nil, name)
    print("ok", name)
  }

  @MainActor static func mirrorBounds() async throws {
    // Only the second mirror keeps the old desktop after a fold.
    func fold(stale: Bool, stuck: Bool = false, nudges: Int) async throws {
      let mac = Mac([mainScreen, sideScreen]), keeper = ScreenKeeper(mac, mac, journal())
      mac.mirrorsByItself = true
      var ticks = 0
      keeper.pause = { _ in ticks += 1 }
      let first = try await keeper.show(duo)
      if stale { mac.oldDesktop = first.desktop }
      mac.keepsOldDesktop = stuck
      ticks = 0
      let next = try await keeper.show(open)
      precondition(next.id == first.id && next.pixelWidth == open.width)
      precondition(mac.log.filter { $0 == "select" }.count == nudges, "mirror nudges, expected \(nudges)")
      precondition((mac.all()[1].desktop != next.desktop) == stuck)
      precondition(ticks == (stuck ? 52 : 2 + nudges), "\(ticks) ticks")
    }
    try await fold(stale: true, nudges: 1)
    try await fold(stale: true, stuck: true, nudges: 2)
    try await fold(stale: false, nudges: 0)

    let old = journal()
    try """
      {"displays":[{"id":1,"uuid":"main","x":0,"y":0,"width":1920,"height":1080,
        "pixelWidth":1920,"pixelHeight":1080,"hz":60,"mirrors":""}],"windows":[]}
      """.write(to: old.url, atomically: true, encoding: .utf8)
    let saved = old.load()!
    var current = mainScreen
    current.desktop = CGSize(width: 1920, height: 1080)
    precondition(saved.displays == [mainScreen] && returning(saved.displays, [current]).isEmpty)
    print("ok mirror bounds and old screen record")
  }

  @MainActor static func logic() async throws {
    try await mirrorBounds()
    try await session("two screens") { _ in }
    try await session("one screen", [mainScreen]) { _ in }
    try await session("macOS mirrors by itself") { $0.mirrorsByItself = true }
    let quiet = Mac([mainScreen], frames), q = ScreenKeeper(quiet, quiet, journal())
    quiet.mirrorsByItself = true
    q.pause = { _ in quiet.tick() }
    _ = try await q.show(duo)
    precondition(quiet.log == ["create 1206x2622@120"], "nothing to change when macOS already mirrored")
    try await session("macOS takes half a second for each step") { $0.slow = 25 }
    try await session("no 120 Hz") { $0.refuses120 = true }
    try await session("the first change is refused") { $0.refusesChanges = 1 }
    try await session("macOS leaves the old layout wrong") { $0.reverts = false }
    // A person's own mirror (a projector) comes back as a mirror.
    var copy = sideScreen
    (copy.mirrors, copy.x, copy.y) = ("main", 0, 0)
    try await session("a mirror that was there before", [mainScreen, copy]) { $0.reverts = false }

    // No display: nothing has changed, and the caller hears about it.
    let none = Mac([mainScreen], frames), n = ScreenKeeper(none, none, journal())
    none.refusesDisplay = true
    n.pause = { _ in none.tick() }
    do { _ = try await n.show(duo); preconditionFailure() } catch {}
    _ = await n.remove()
    let same = await n.putBack()
    precondition(same && none.state.displays == [mainScreen] && none.state.frames == frames)

    // The side screen was unplugged during the session: the main one still goes back.
    let less = Mac([mainScreen, sideScreen], frames), l = ScreenKeeper(less, less, journal())
    less.reverts = false
    l.pause = { _ in less.tick() }
    _ = try await l.show(duo)
    less.state.displays.removeAll { $0.id == 2 }
    _ = await l.remove()
    let most = await l.putBack()
    precondition(most && less.state.displays == [mainScreen])

    // A display that won't leave is reported, not waited for.
    let stuck = Mac([mainScreen], frames), k = ScreenKeeper(stuck, stuck, journal())
    k.pause = { _ in stuck.tick() }
    _ = try await k.show(duo)
    stuck.stays = true
    let left = await k.remove()
    precondition(!left)
    print("ok refused, unplugged and stuck")

    // Black from the start, again and again, but never over a lock screen, and
    // not once someone at the Mac has asked to see.
    let shop = Mac([mainScreen]), veil = ScreenVeil(shop)
    var locked = false
    veil.needed = { locked }
    veil.renew()
    precondition(!veil.on && shop.black == 0)
    veil.want(true)
    veil.renew()
    precondition(veil.on && shop.black == 2)
    locked = true
    veil.renew()
    precondition(!veil.on && shop.black == 0)
    locked = false
    veil.renew()
    precondition(veil.on && shop.black == 1)
    veil.lift()
    veil.want(true)
    precondition(!veil.on && shop.black == 0)
    let ended = DispatchWorkItem {}
    var steps: [Int32] = [0, 1, -1]
    negotiateDisplay(ended) { steps.removeFirst() }
    precondition(ended.isCancelled, "a viewer left during display setup")
    precondition(keepScreen(left: 1, silent: 0, keep: 30_000) == 0, "left on purpose")
    precondition(keepScreen(left: 0, silent: 200, keep: 30_000) == 29_800, "from the last sign of life")
    precondition(keepScreen(left: 0, silent: 29_500, keep: 30_000) == 0 && keepScreen(left: 0, silent: 90_000, keep: 30_000) == 0)
    precondition(keepScreen(left: 2, silent: 90_000, keep: 30_000) == 30_000, "takeover")
    precondition(keepScreen(left: 3, silent: 90_000, keep: 30_000) == 30_000, "resize")
    precondition(!screenIsOurs(nil) && !screenIsOurs(["CGSSessionScreenIsLocked": true]))
    precondition(!screenIsOurs(["kCGSSessionOnConsoleKey": false]) && screenIsOurs(["kCGSSessionOnConsoleKey": true]))
    print("ok black")

    // The helper died too. macOS dropped the display. The next start has only the record.
    let mac = Mac([mainScreen, sideScreen], frames), record = journal()
    mac.reverts = false
    let a = ScreenKeeper(mac, mac, record)
    a.pause = { _ in mac.tick() }
    _ = try await a.show(duo)
    mac.gone()
    precondition(mac.state.frames != frames && mac.state.displays != [mainScreen, sideScreen])
    let b = ScreenKeeper(mac, mac, record)
    b.pause = { _ in mac.tick() }
    let back = await b.putBack()
    precondition(back && mac.state.displays == [mainScreen, sideScreen] && mac.state.frames == frames && record.load() == nil)
    let twice = await b.putBack()
    precondition(twice)
    print("ok finished by the next start")
  }

  /// A host process with a real helper, ended in every way a host can end.
  static func ending(_ how: String) throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-screen-\(getpid())/\(how)")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let host = Process(), out = Pipe(), log = Pipe()
    host.executableURL = Bundle.main.executableURL
    host.arguments = ["host", dir.path, how]
    (host.standardOutput, host.standardError) = (out, log)
    try host.run()
    let line = String(decoding: out.fileHandleForReading.availableData, as: UTF8.self)
    precondition(line.contains("\"display\":9"), "\(how): \(line)")
    if how == "crash" { kill(host.processIdentifier, SIGKILL) }
    if how == "quit" { kill(host.processIdentifier, SIGTERM) }
    // The helper has the other end of this pipe: the end of it is the end of both.
    let said = String(decoding: log.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
    let state = try JSONDecoder().decode(Mac.State.self, from: Data(contentsOf: dir.appendingPathComponent("mac.json")))
    precondition(state.displays == [mainScreen, sideScreen] && state.frames == frames, "\(how): \(said)")
    precondition(!FileManager.default.fileExists(atPath: dir.appendingPathComponent("screen.json").path), how)
    print("ok host ended by", how)
  }

  /// A helper that is only waiting for a viewer leaves the screen to others,
  /// and goes with its host.
  @MainActor static func waiting() throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-screen-\(getpid())/waiting")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let helper = Process(), orders = Pipe()
    helper.executableURL = Bundle.main.executableURL
    helper.arguments = ["helper", dir.path]
    (helper.standardInput, helper.standardOutput) = (orders, Pipe())
    try helper.run()
    usleep(700_000)
    precondition(helper.isRunning)
    precondition(ScreenJournal(dir.appendingPathComponent("screen.json")).hold(seconds: 0), "the lock was taken early")
    let start = Date()
    try orders.fileHandleForWriting.close()
    helper.waitUntilExit()
    precondition(helper.terminationStatus == 0 && Date().timeIntervalSince(start) < 2)
    let state = try JSONDecoder().decode(Mac.State.self, from: Data(contentsOf: dir.appendingPathComponent("mac.json")))
    precondition(state.displays == [mainScreen, sideScreen] && state.frames == frames, "it changed something")
    precondition(!FileManager.default.fileExists(atPath: dir.appendingPathComponent("screen.json").path), "it wrote a record")
    print("ok helper that waits")
  }

  @MainActor static func host(_ dir: URL, _ how: String) throws {
    let helper = Process(), orders = Pipe(), answers = Pipe()
    helper.executableURL = Bundle.main.executableURL
    helper.arguments = ["helper", dir.path]
    (helper.standardInput, helper.standardOutput) = (orders, answers)
    try helper.run()
    try orders.fileHandleForWriting.write(contentsOf: JSONEncoder().encode(duo) + Data([10]))
    FileHandle.standardOutput.write(answers.fileHandleForReading.availableData)
    if how == "close" { try orders.fileHandleForWriting.close(); helper.waitUntilExit(); exit(helper.terminationStatus) }
    if how == "exit" { exit(1) }
    while true { sleep(60) }
  }

  /// A viewer wakes the display once, also one that says it is on, and waits for one that is off.
  @MainActor static func waking() async {
    var left = 0, woken = 0
    let asleep = { left -= 1; return left >= 0 }
    let on = await wakeDisplays(asleep: asleep, wake: { woken += 1 })
    precondition(on && woken == 1)
    left = 3
    let back = await wakeDisplays(asleep: asleep, wake: { woken += 1 })
    precondition(back && woken == 2)
    let stuck = await wakeDisplays(seconds: 0.1, asleep: { true }, wake: { woken += 1 })
    precondition(!stuck && woken == 3)
    print("ok displays woken")
  }

  /// A helper that hangs while the screen is black doesn't keep it that way.
  static func hanging() throws {
    let p = Process()
    p.executableURL = Bundle.main.executableURL
    p.arguments = ["hang"]
    let start = Date()
    try p.run()
    p.waitUntilExit()
    precondition(p.terminationStatus == 4 && Date().timeIntervalSince(start) < 5)
    print("ok hung helper ended")
  }

  /// The host waits for one restore after a bad exit, none after a clean one.
  @MainActor static func helperExit() async throws {
    let screen = SessionScreen(), file = folder.appendingPathComponent("status")
    for how in ["0", "2", "3", "4", "kill"] {
      try how.write(to: file, atomically: true, encoding: .utf8)
      try screen.prepare()
      await screen.end()
      let result = try String(contentsOf: file, encoding: .utf8)
      precondition(result == (how == "0" ? how : how + " restored"), "helper exit \(how): \(result)")
    }
    print("ok restore after a bad helper exit")
  }

  @MainActor static func main() async throws {
    setvbuf(stdout, nil, _IOLBF, 0)
    let args = CommandLine.arguments
    if args.count > 1, args[1] == ScreenChild.argument || args[1] == ScreenChild.restore {
      let file = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-screen-\(getppid())/status")
      let how = try String(contentsOf: file, encoding: .utf8)
      if args[1] == ScreenChild.argument {
        _ = FileHandle.standardInput.readDataToEndOfFile()
        if how == "kill" { raise(SIGKILL) }
        exit(Int32(how)!)
      }
      precondition(Array(args.dropFirst()) == [ScreenChild.restore, "--if-idle"])
      try (how + " restored").write(to: file, atomically: true, encoding: .utf8)
      return
    }
    if args.count == 2, args[1] == "hang" {
      let watch = ScreenWatch()
      watch.beat(true)
      watch.start(seconds: 1)
      sleep(60)
      exit(0)
    }
    if args.count > 2 {
      let dir = URL(fileURLWithPath: args[2])
      if args[1] == "host" { try host(dir, args[3]) }
      let mac = Mac([mainScreen, sideScreen], frames, file: dir.appendingPathComponent("mac.json"))
      return ScreenChild.run(mac, mac, ScreenJournal(dir.appendingPathComponent("screen.json")))
    }
    defer { try? FileManager.default.removeItem(at: folder) }
    try await logic()
    for how in ["close", "exit", "quit", "crash"] { try ending(how) }
    try hanging()
    try await helperExit()
    await waking()
    try waiting()
    // Two hosts never change the screen at once.
    let one = journal(), two = ScreenJournal(one.url)
    precondition(one.hold(seconds: 0) && !two.hold(seconds: 0.1))
    print("Screen tests passed")
  }
}
