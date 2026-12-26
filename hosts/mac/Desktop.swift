import AppKit
import ApplicationServices

// When a host ends, macOS can start it again for its menu bar icon, without
// arguments. That one would keep the port and the socket from the host that the
// app's agent starts. Without the agent, a host may run with no arguments.
func skipHostLaunch(_ flags: [String], home: URL, exists: (String) -> Bool) -> Bool {
  guard flags.count == 1 else { return false }
  // LaunchAgent.labels in clients/apple/Share.swift.
  return [
    "Library/LaunchAgents/in.kix.laminar.share.plist",
    "Library/LaunchAgents/com.dreambard.laminar.share.plist",
  ].contains { exists(home.appending(path: $0).path) }
}

/// On unless `--view-only`, as on every host. A host that only this Mac can
/// reach is a test, and a test never controls the real desktop by default.
func desktopControlRequested(_ flags: [String], desktop: Bool, local: Bool) -> Bool {
  desktop && !flags.contains("--view-only") && (!local || flags.contains("--control"))
}

/// A host that only this Mac itself can reach: its own test pairings.
/// `address` alone doesn't say so: a host that follows its addresses starts
/// on 127.0.0.1 too.
func loopbackOnly(_ address: String, follows: Bool, flags: [String]) -> Bool {
  !follows && address.hasPrefix("127.")
}

/// Says that this Mac's encoder serves a session, so our own checks take turns
/// on it. It counts while the file is
/// locked, which ends with the process, and was touched in the last 10 seconds,
/// which ends if the session's thread hangs. Without it only our checks are
/// ruder, so a failure here never holds a session up.
final class SessionMark: @unchecked Sendable {
  private var file: Int32
  private var touched = 0.0
  init(folder: String = NSHomeDirectory() + "/Library/Caches/laminar") {
    try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
    file = open(folder + "/session", O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
    // A check that is looking holds it for microseconds.
    for _ in 0..<50 where file >= 0 {
      if flock(file, LOCK_SH | LOCK_NB) == 0 { break }
      usleep(1000)
    }
    refresh()
  }
  /// From the session's own thread, on every turn.
  func refresh() {
    guard file >= 0, CACurrentMediaTime() - touched > 2 else { return }
    touched = CACurrentMediaTime()
    futimes(file, nil)
  }
  /// After the session's thread has ended.
  func end() {
    if file >= 0 { close(file) }
    file = -1
  }
}

// A capture callback can run on a different queue from the session pump.
final class CaptureFailure: @unchecked Sendable {
  private let lock = NSLock()
  private var failure: Error?
  var error: Error? { lock.withLock { failure } }
  func record(_ error: Error) {
    lock.withLock { if failure == nil { failure = error } }
  }
}

func macIsLocked(_ session: [String: Any]?) -> Bool {
  session?["CGSSessionScreenIsLocked"] as? Bool == true
}

// Serialize termination with input on the main queue. Install once for
// the process, and only retain the current session while it is active.
@MainActor enum ControlExit {
  static weak var active: DesktopInput?
  private static var sources: [DispatchSourceSignal] = []
  static func install() {
    guard sources.isEmpty else { return }
    atexit {
      if Thread.isMainThread {
        MainActor.assumeIsolated { ControlExit.active?.finish() }
      } else {
        DispatchQueue.main.sync { ControlExit.active?.finish() }
      }
    }
    for number in [SIGINT, SIGTERM] {
      signal(number, SIG_IGN)
      let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
      source.setEventHandler {
        active?.finish()
        exit(128 + number)
      }
      sources.append(source)
      source.resume()
    }
  }
}

// The host creates this sink only for a trusted, pinned desktop session.
// Keep the event destination injectable so tests never post to the session.
@MainActor final class DesktopInput {
  let bounds: CGRect
  let emit: (CGEvent) -> Void
  private var point: CGPoint
  var normalized: CGPoint {
    CGPoint(x: (point.x-bounds.minX)/(bounds.width-1), y: (point.y-bounds.minY)/(bounds.height-1))
  }
  private let clickInterval: Double
  private let clock: () -> Double
  private var watchdog: DispatchSourceTimer?
  // The mouse buttons that are down, and which click of a row each is. A game
  // aims with one while it fires with another.
  private var buttons: [UInt16: Int64] = [:]
  private let downs: [CGEventType] = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
  private let ups: [CGEventType] = [.leftMouseUp, .rightMouseUp, .otherMouseUp]
  private let drags: [CGEventType] = [.leftMouseDragged, .rightMouseDragged, .otherMouseDragged]
  private var policy = InputPolicy()
  private var lastClick: (CGPoint, Double, UInt16, Int64)?

  init(
    _ bounds: CGRect, cursor: CGPoint, clock: @escaping () -> Double = CACurrentMediaTime,
    clickInterval: Double = NSEvent.doubleClickInterval, emit: @escaping (CGEvent) -> Void
  ) {
    self.clickInterval = clickInterval
    self.clock = clock
    self.bounds = bounds
    self.emit = emit
    point = bounds.contains(cursor) ? cursor : CGPoint(x: bounds.midX, y: bounds.midY)
  }

  // Controller buttons are held until the corresponding level clears.
  // Merge slots so disconnecting one player cannot release another's key.
  private var pads: [UInt8: (Pad, Double)] = [:]
  private var padTimer: DispatchSourceTimer?
  private var held: Set<CGKeyCode> = []
  private var firing = false, aiming = false

  func gamepad(_ pad: Pad) {
    if pad.caps == 0 {
      pads.removeValue(forKey: pad.index)
    } else {
      pads[pad.index] = (pad, clock())
    }
    updatePads(move: false)
    guard padTimer == nil, !pads.isEmpty else { return }
    let timer = DispatchSource.makeTimerSource(queue: .main)
    timer.schedule(deadline: .now(), repeating: .milliseconds(8))
    timer.setEventHandler { [weak self] in self?.updatePads(move: true) }
    padTimer = timer
    timer.resume()
  }

  func updatePads(move: Bool) {
    pads = pads.filter { clock() - $0.value.1 < 0.35 }
    var next = Set<CGKeyCode>()
    var fire = false
    var aim = false
    var dx = 0
    var dy = 0
    for (p, _) in pads.values {
      if p.lx < -12384 { next.insert(0) }  // A
      if p.lx > 12384 { next.insert(2) }  // D
      if p.ly > 12384 { next.insert(13) }  // W
      if p.ly < -12384 { next.insert(1) }  // S
      // Space, E, R, Q, 1, 2, C, F, arrows, Esc, Tab.
      for (bit, key) in [49, 14, 15, 12, 18, 19, 8, 3, 126, 125, 123, 124, 53, 48].enumerated()
      where p.buttons & (1 << bit) != 0 {
        next.insert(CGKeyCode(key))
      }
      fire = fire || p.rt > 80
      aim = aim || p.lt > 80
      dx += Int(p.rx) / 4644
      dy -= Int(p.ry) / 4644
    }
    for code in held.symmetricDifference(next) {
      if let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: next.contains(code)) {
        e.flags = []
        emit(e)
      }
    }
    held = next
    if fire != firing {
      firing = fire
      if buttons[0] == nil { mouse(fire ? downs : ups, 0, [], 1) }
    }
    if aim != aiming {
      aiming = aim
      if buttons[1] == nil { mouse(aim ? downs : ups, 1, [], 1) }
    }
    if move && (dx != 0 || dy != 0) {
      var a = Action()
      a.kind = 1
      a.x = Int32(dx)
      a.y = Int32(dy)
      apply(a)
    }
    if pads.isEmpty {
      padTimer?.cancel()
      padTimer = nil
    }
  }

  private var physical = Set<CGKeyCode>()
  private var typed: (Injection, CGEventFlags)?

  func finish() {
    untype()
    for code in physical {
      if let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) {
        event.flags = []
        emit(event)
      }
    }
    physical.removeAll()
    pads.removeAll()
    updatePads(move: false)
    endDrag()
    lastClick = nil
    policy = InputPolicy()
  }

  private func lift(_ button: UInt16, _ flags: CGEventFlags) {
    guard let count = buttons.removeValue(forKey: button) else { return }
    if buttons.isEmpty {
      watchdog?.cancel()
      watchdog = nil
    }
    if (button == 0 && firing) || (button == 1 && aiming) { return }
    mouse(ups, button, flags, count)
  }
  private func endDrag() {
    for button in buttons.keys.sorted() { lift(button, []) }
  }

  func checkDrag() {
    if live_drag_expired(&policy, clock()) { endDrag() }
  }

  private func clickCount(_ click: UInt16) -> Int64 {
    let now = clock()
    var count: Int64 = 1
    if let (p, t, r, n) = lastClick, r == click,
      hypot(p.x - point.x, p.y - point.y) <= 4, now - t < clickInterval
    {
      count += n % 3
    }
    lastClick = (point, now, click, count)
    return count
  }

  /// `types` are for the left button, the right one and all the others.
  private func mouse(
    _ types: [CGEventType], _ button: UInt16, _ flags: CGEventFlags, _ count: Int64, by step: CGVector? = nil
  ) {
    let kind = min(2, Int(button))
    if let event = CGEvent(
      mouseEventSource: nil, mouseType: types[kind],
      mouseCursorPosition: point, mouseButton: [.left, .right, .center][kind])
    {
      event.flags = flags
      if button > 2 { event.setIntegerValueField(.mouseEventButtonNumber, value: Int64(button)) }
      if let step {
        event.setIntegerValueField(.mouseEventDeltaX, value: Int64(step.dx.rounded()))
        event.setIntegerValueField(.mouseEventDeltaY, value: Int64(step.dy.rounded()))
      }
      event.setIntegerValueField(.mouseEventClickState, value: count)
      emit(event)
    }
  }

  @discardableResult func apply(_ a: Action) -> Bool {
    if (a.kind == 2 || a.kind == 5 || a.kind == 6) && (firing || aiming) { return false }
    var result = Injection()
    if a.kind == TYPED || a.kind == 4 || a.kind == 9 { untype() }
    guard live_translate(&policy, a, clock(), &result) else { return a.kind == TYPED }
    var flags = CGEventFlags()
    if result.modifiers & 1 != 0 { flags.insert(.maskCommand) }
    if result.modifiers & 2 != 0 { flags.insert(.maskAlternate) }
    if result.modifiers & 4 != 0 { flags.insert(.maskControl) }
    if result.modifiers & 8 != 0 { flags.insert(.maskShift) }
    switch a.kind {
    case 1, 8:
      func coordinate(_ old: CGFloat, _ value: Int32, _ origin: CGFloat, _ length: CGFloat)
        -> CGFloat
      {
        let offset =
          // To the quarter of a point: the 65536 steps end just beside whole ones, and
          // a program that cuts 599.99 off to 599 would be a pixel out.
          a.kind == 8 ? (CGFloat(value) * (length - 1) / 65535 * 4).rounded() / 4 : old - origin + CGFloat(value)
        return origin + min(length - 1, max(0, offset))
      }
      let previous = point
      point = CGPoint(
        x: coordinate(point.x, a.x, bounds.minX, bounds.width),
        y: coordinate(point.y, a.y, bounds.minY, bounds.height))
      // A mouse goes on telling how far it was pushed when the pointer is at the edge:
      // a game that holds the mouse turns by these steps alone.
      let step = a.kind == 1 ? CGVector(dx: CGFloat(a.x), dy: CGFloat(a.y)) : CGVector(dx: point.x - previous.x, dy: point.y - previous.y)
      if !buttons.isEmpty && step == .zero { return true }
      // With several down, a Mac's own mouse drags with the first of them.
      if let down = buttons.keys.min() ?? (firing ? 0 : aiming ? 1 : nil) {
        mouse(drags, down, flags, 1, by: step)
      } else {
        mouse([.mouseMoved], 0, flags, 0, by: step)
      }
    case 2, 5:
      let click: UInt16 = a.kind == 5 ? 1 : a.key
      let count = clickCount(click)
      mouse(downs, click, flags, count)
      mouse(ups, click, flags, count)
    case 6:
      let count = clickCount(a.key)
      buttons[a.key] = count
      if watchdog == nil {
        let timer = DispatchSource.makeTimerSource(queue: .main)
        timer.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100))
        timer.setEventHandler { [weak self] in self?.checkDrag() }
        watchdog = timer
        timer.resume()
      }
      mouse(downs, a.key, flags, count)
    case 7:
      lift(a.key, flags)
    case 3:
      guard
        let e = CGEvent(
          scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2,
          wheel1: a.y, wheel2: a.x, wheel3: 0)
      else { return false }
      e.location = point
      e.flags = flags
      e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
      e.setIntegerValueField(.scrollWheelEventScrollPhase, value: Int64(a.phase))
      e.setIntegerValueField(.scrollWheelEventMomentumPhase, value: Int64(a.momentum))
      emit(e)
    case 11, 12:
      let down = a.kind == 11
      let code = result.mac_key
      guard down || physical.contains(code),
        let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
      else { return false }
      if down {
        if !physical.insert(code).inserted {
          event.setIntegerValueField(.keyboardEventAutorepeat, value: 1)
        }
      } else {
        physical.remove(code)
      }
      event.flags = flags.union(Self.marks(code))
      emit(event)
    case 4, 9:
      let code = result.mac_key
      if physical.contains(code) || held.contains(code) {
        // Held on a keyboard or stick too: text goes without that key.
        if result.length > 0 { result.mac_key = 0 }
        key(result, flags, true)
        key(result, flags, false)
      } else {
        key(result, flags, true)
        physical.insert(code)
        typed = (result, flags)
      }
    default: return false
    }
    return true
  }

  /// What was typed last goes up again: TYPED in core/live/src/input.rs, or something else came.
  private func untype() {
    guard let (result, flags) = typed else { return }
    typed = nil
    physical.remove(result.mac_key)
    key(result, flags, false)
  }

  /// What a Mac keyboard says with these keys itself. macOS keeps its own shortcuts with
  /// it: without, Control and an arrow opened no Mission Control and moved no space.
  private static func marks(_ code: UInt16) -> CGEventFlags {
    switch code {
    case 123...126: [.maskSecondaryFn, .maskNumericPad]  // the arrows
    case 122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,  // F1 to F20
      114...117, 119, 121: .maskSecondaryFn  // help, home, page up, forward delete, end, page down
    default: []
    }
  }

  private func key(_ result: Injection, _ flags: CGEventFlags, _ down: Bool) {
    guard let event = CGEvent(keyboardEventSource: nil, virtualKey: result.mac_key, keyDown: down)
    else { return }
    event.flags = flags.union(Self.marks(result.mac_key))
    if result.length > 0 {
      event.keyboardSetUnicodeString(stringLength: Int(result.length), unicodeString: [result.first, result.second])
    }
    emit(event)
  }
}

// Marks a controlling session. No badge on
// the screen, which would distract: the macOS screen-recording indicator already shows capture.
@MainActor final class ControlIndicator {
  init?() { print("Controlling client connected") }
  func hide() { print("Controlling client disconnected") }
}

/// What the host log says it listens on: loopback, tailnet, LAN or any, never the address.
func listenKind(_ address: String) -> String {
  let host = address.hasPrefix("[") ? String(address.dropFirst().prefix { $0 != "]" })
    : String(address.split(separator: ":").dropLast().joined(separator: ":"))
  if host == "0.0.0.0" || host == "::" { return "any" }
  if host.hasPrefix("127.") || host == "::1" { return "loopback" }
  let parts = host.split(separator: ".").compactMap { Int($0) }
  if parts.count == 4 && parts[0] == 100 && (64...127).contains(parts[1]) { return "tailnet" }
  if host.lowercased().hasPrefix("fd7a:115c:a1e0") { return "tailnet" }
  return "LAN"
}
