// Build with Desktop.swift, Viewport.swift and Live.h only. Record events in memory, never post.
import AppKit

@main struct DesktopTests {
  // Exercise the actual process hooks in isolation. Write one byte per
  // transition to the parent, including any release during exit.
  @MainActor static func exitChild(_ number: Int32) -> Never {
    ControlExit.install()
    let input = DesktopInput(CGRect(x: 0, y: 0, width: 100, height: 100), cursor: .zero) {
      FileHandle.standardOutput.write(Data([UInt8($0.type.rawValue)]))
    }
    ControlExit.active = input
    var down = Action()
    down.kind = 6
    input.apply(down)
    withExtendedLifetime(input) {
      if number == 0 { exit(0) }
      DispatchQueue.main.asyncAfter(deadline: .now() + 4) { exit(1) }
      kill(getpid(), number)
      RunLoop.main.run()
    }
    exit(2)
  }

  static func testExit(_ number: Int32) throws {
    let child = Process()
    let pipe = Pipe()
    child.executableURL = Bundle.main.executableURL
    child.arguments = [String(number)]
    child.standardOutput = pipe
    try child.run()
    child.waitUntilExit()
    precondition(child.terminationStatus == (number == 0 ? 0 : 128 + number))
    let bytes = pipe.fileHandleForReading.readDataToEndOfFile()
    precondition(
      Array(bytes) == [CGEventType.leftMouseDown, .leftMouseUp].map { UInt8($0.rawValue) })
  }

  static func testHostLaunch() {
    let home = URL(fileURLWithPath: "/Users/user", isDirectory: true)
    let bare = ["laminar-host"]
    let agent = bare + ["--desktop", "virtual", "--share", "--bind", "auto:49761"]
    precondition(!skipHostLaunch(bare, home: home, exists: { _ in false }))
    for file in [
      "/Users/user/Library/LaunchAgents/in.kix.laminar.share.plist",
      "/Users/user/Library/LaunchAgents/com.dreambard.laminar.share.plist",
    ] {
      precondition(skipHostLaunch(bare, home: home, exists: { $0 == file }))
      precondition(!skipHostLaunch(agent, home: home, exists: { $0 == file }))
      precondition(!skipHostLaunch(bare + ["--setup"], home: home, exists: { $0 == file }))
    }
  }

  @MainActor static func main() throws {
    if CommandLine.arguments.count == 2 { exitChild(Int32(CommandLine.arguments[1])!) }
    testHostLaunch()
    for number in [0, SIGINT, SIGTERM] { try testExit(number) }
    precondition(!macIsLocked(nil) && !macIsLocked([:]))
    precondition(macIsLocked(["CGSSessionScreenIsLocked": NSNumber(value: true)]))
    precondition(!macIsLocked(["CGSSessionScreenIsLocked": false]))
    let failure = CaptureFailure()
    precondition(failure.error == nil)
    DispatchQueue.global().sync { failure.record(CocoaError(.fileReadUnknown)) }
    failure.record(CocoaError(.featureUnsupported))
    precondition((failure.error as? CocoaError)?.code == .fileReadUnknown)
    for local in [false, true] {
      precondition(desktopControlRequested([], desktop: true, local: local) == !local)
      precondition(desktopControlRequested(["--allow-input"], desktop: true, local: local) == !local)
      precondition(desktopControlRequested(["--control"], desktop: true, local: local))
      precondition(!desktopControlRequested(["--view-only"], desktop: true, local: local))
      precondition(!desktopControlRequested(["--control", "--view-only"], desktop: true, local: local))
      precondition(!desktopControlRequested(["--control"], desktop: false, local: local))
      precondition(!desktopControlRequested([], desktop: false, local: local))
    }
    // Only a host nobody else can reach may approve a pairing by itself.
    let own = "127.0.0.1:49761"
    precondition(loopbackOnly(own, follows: false, flags: []))
    precondition(!loopbackOnly(own, follows: true, flags: ["--bind", "--share"]))
    precondition(!loopbackOnly("100.64.0.1:49761", follows: false, flags: ["--bind"]))
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let mark = SessionMark(folder: folder.path), second = SessionMark(folder: folder.path)
    let file = folder.appendingPathComponent("session").path
    let check = open(file, O_RDWR)
    precondition(check >= 0 && flock(check, LOCK_EX | LOCK_NB) != 0)
    mark.end()
    precondition(flock(check, LOCK_EX | LOCK_NB) != 0, "another host still has a session")
    // Touched by the session's own turns only, so a hang shows.
    var old = [timeval(tv_sec: 1000, tv_usec: 0), timeval(tv_sec: 1000, tv_usec: 0)]
    precondition(utimes(file, &old) == 0)
    func age() -> Double {
      -((try! FileManager.default.attributesOfItem(atPath: file))[.modificationDate] as! Date).timeIntervalSinceNow
    }
    second.refresh()
    precondition(age() > 1000, "touched again too soon")
    usleep(2_100_000)
    second.refresh()
    precondition(age() < 1)
    second.end()
    second.refresh()
    precondition(flock(check, LOCK_EX | LOCK_NB) == 0)
    close(check)
    try? FileManager.default.removeItem(at: folder)
    var padTime = 0.0
    var types: [CGEventType] = []
    let padInput = DesktopInput(
      CGRect(x: 0, y: 0, width: 100, height: 100), cursor: .zero,
      clock: { padTime }, emit: { types.append($0.type) })
    var pad = Pad()
    pad.caps = 3
    pad.buttons = 1
    pad.rt = 255
    pad.rx = 25800
    padInput.gamepad(pad)
    pad.index = 1
    padInput.gamepad(pad)
    padInput.updatePads(move: true)
    pad.caps = 0
    padInput.gamepad(pad)
    precondition(types == [.keyDown, .leftMouseDown, .leftMouseDragged])
    padTime = 0.4
    padInput.updatePads(move: true)
    precondition(types.suffix(2) == [.keyUp, .leftMouseUp])
    pad.caps = 3
    padInput.gamepad(pad)
    padInput.finish()
    precondition(types.suffix(2) == [.keyUp, .leftMouseUp])
    var view = live_view()
    precondition(view.resize(ratio: 0.25))
    precondition(view.remote(.zero).y < 0)
    let drawingSize = CGSize(width: 400, height: 600)
    precondition(view.touch(.zero, size: drawingSize) == nil)
    precondition(view.touch(SIMD2(0.999, 0.624), size: drawingSize) == SIMD2(1, 1))
    precondition(view.touch(SIMD2(0.001, 0.376), size: drawingSize) == .zero)
    let point = SIMD2<Float>(0.75, 0.5)
    let anchor = view.remote(point)
    view.pinch(by: 3, at: point, anchor: anchor)
    precondition(view.remote(point) == anchor)
    view.pan(to: SIMD2(-2, 2))
    precondition(view.x == 0.5 / 3 && view.y == 0.5)
    precondition(view.resize(ratio: 2))
    view.pinch(by: 0.1, at: point, anchor: anchor)
    precondition(view.center == SIMD2(repeating: 0.5) && view.scale == SIMD2(0.5, 1))
    var events = [CGEvent]()
    var now = 0.0
    let input = DesktopInput(
      CGRect(x: -1080, y: 120, width: 1080, height: 1920),
      cursor: .zero, clock: { now }, clickInterval: 0.5,
      emit: { events.append($0) })
    func send(_ kind: Int32, _ x: Int32 = 0, _ y: Int32 = 0, key: UInt16 = 0, mods: UInt16 = 0) {
      input.apply(
        Action(
          kind: kind, x: x, y: y, phase: 0, momentum: kind == 3 ? 2 : 0, key: key, modifiers: mods, input_seq: 0))
      if kind == 4 || kind == 9 { send(TYPED) }
    }
    send(8, 0, 65535)
    precondition(events.last!.location == CGPoint(x: -1080, y: 2039))
    send(1, 2000, 30)
    precondition(events.last!.location == CGPoint(x: -1, y: 2039))
    // At the edge a push is still told in full, as a game that holds the mouse needs it.
    precondition(events.last!.getIntegerValueField(.mouseEventDeltaX) == 2000 && events.last!.getIntegerValueField(.mouseEventDeltaY) == 30)
    send(2)
    send(5)
    send(6)
    send(1, -20, -20)
    input.finish()
    precondition(
      events.map(\.type) == [
        .mouseMoved, .mouseMoved, .leftMouseDown, .leftMouseUp,
        .rightMouseDown, .rightMouseUp, .leftMouseDown, .leftMouseDragged, .leftMouseUp,
      ])
    send(3, 1, -12)
    precondition(events.last!.getIntegerValueField(.scrollWheelEventMomentumPhase) == 2)
    send(4, key: 99, mods: 1)
    precondition(events.last!.flags.contains(.maskCommand))
    precondition(events.last!.getIntegerValueField(.keyboardEventKeycode) == 8)
    send(9, key: 123, mods: 14)
    precondition(events.last!.flags.contains([.maskAlternate, .maskControl, .maskShift]))
    precondition(events.last!.flags.contains([.maskSecondaryFn, .maskNumericPad]))
    precondition(events.last!.getIntegerValueField(.keyboardEventKeycode) == 123)
    // Mission Control, as the quick menu presses it: macOS knows Control and Up only with the mark.
    send(11, key: 224, mods: 4)
    send(11, key: 82, mods: 4)
    precondition(events.last!.flags == [.maskControl, .maskSecondaryFn, .maskNumericPad])
    send(12, key: 82, mods: 4)
    send(12, key: 224, mods: 0)
    for key: UInt16 in [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111] {
      send(9, key: key, mods: 1)
      precondition(events.suffix(2).map(\.type) == [.keyDown, .keyUp])
      precondition(events.last!.getIntegerValueField(.keyboardEventKeycode) == Int64(key))
      precondition(events.last!.flags == [.maskCommand, .maskSecondaryFn])
    }
    let n = events.count
    for unit in "🌿".utf16 { send(4, key: unit) }
    precondition(events.count == n + 2)
    var size = 0
    var units = [UInt16](repeating: 0, count: 2)
    events[n].keyboardGetUnicodeString(
      maxStringLength: 2, actualStringLength: &size, unicodeString: &units)
    precondition(String(decoding: units, as: UTF16.self) == "🌿")
    send(4, key: 65, mods: 1)
    precondition(events.last!.flags.contains([.maskCommand, .maskShift]))
    precondition(events.last!.getIntegerValueField(.keyboardEventKeycode) == 0)
    // Typed on a phone: the key a game looks for, with the text beside it, down until TYPED.
    // A session that ends before that lifts it.
    for end in [false, true] {
      let n = events.count
      input.apply(Action(kind: 4, x: 0, y: 0, phase: 0, momentum: 0, key: 119, modifiers: 0, input_seq: 0))
      precondition(events.count == n + 1 && events[n].type == .keyDown)
      precondition(events[n].getIntegerValueField(.keyboardEventKeycode) == 13)
      events[n].keyboardGetUnicodeString(maxStringLength: 2, actualStringLength: &size, unicodeString: &units)
      precondition(String(decoding: units.prefix(size), as: UTF16.self) == "w")
      if end { input.finish() } else { send(TYPED) }
      precondition(events.count == n + 2 && events[n + 1].type == .keyUp)
      precondition(events[n + 1].getIntegerValueField(.keyboardEventKeycode) == 13)
    }
    let punctuation = #"~!@#$%^&*()_+{}|:"<>?"#.utf16
    let codes: [Int64] = [
      50, 18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24, 33, 30, 42, 41, 39, 43, 47, 44,
    ]
    precondition(codes.count == punctuation.count)
    for (unit, code) in zip(punctuation, codes) {
      send(4, key: unit, mods: 4)
      for event in events.suffix(2) {
        precondition(event.flags.contains([.maskControl, .maskShift]))
        precondition(event.getIntegerValueField(.keyboardEventKeycode) == code)
      }
    }
    for text in ["?", "é", "🌿"] {
      let mods: UInt16 = text == "?" ? 0 : 2
      for (i, unit) in text.utf16.enumerated() { send(4, key: unit, mods: i == 0 ? mods : 0) }
      let event = events.last!
      event.keyboardGetUnicodeString(
        maxStringLength: 2, actualStringLength: &size, unicodeString: &units)
      precondition(String(decoding: units.prefix(size), as: UTF16.self) == text)
      precondition(event.flags.contains(.maskAlternate) == (mods != 0))
    }

    for (i, count) in [1, 2, 3, 1, 1].enumerated() {
      send(8, i == 4 ? 2000 : Int32(120 * i), 100)
      send(2)
      for event in events.suffix(2) {
        precondition(event.getIntegerValueField(.mouseEventClickState) == count)
      }
    }
    now += 0.51
    send(2)
    precondition(events.last!.getIntegerValueField(.mouseEventClickState) == 1)

    send(6)
    now += 1.5
    send(1, 2)
    now += 1.5
    input.checkDrag()
    precondition(events.last!.type == .leftMouseDragged)
    send(8, 800, 500)
    now += 1.9
    send(1)
    input.checkDrag()
    precondition(events.last!.type == .leftMouseDragged)
    let before = events.count
    now += 0.2
    input.checkDrag()
    precondition(events.count == before)
    now += 1.85
    input.checkDrag()
    send(7)
    input.finish()
    precondition(events.count == before + 1 && events.last!.type == .leftMouseUp)
    precondition(events.last!.location == events[before - 1].location)
    send(6)
    now += 2.1
    input.checkDrag()
    precondition(events.last!.type == .leftMouseUp)
    for button: UInt16 in [1, 2] {
      send(6, key: button)
      send(1, 20)
      send(7)
      send(7, key: button)
      let expected: [CGEventType] = button == 1
        ? [.rightMouseDown, .rightMouseDragged, .rightMouseUp]
        : [.otherMouseDown, .otherMouseDragged, .otherMouseUp]
      precondition(events.suffix(3).map(\.type) == expected)
      precondition(events.last!.getIntegerValueField(.mouseEventButtonNumber) == Int64(button))
    }
    // Aim with the right button, fire with the left, and one at the side.
    let first = events.count
    send(6, key: 1)
    send(6, key: 3)
    for _ in 0..<2 {
      send(6)
      send(6)
      send(1, 5)
      send(7)
    }
    send(1, 5)
    send(7, key: 1)
    send(1, 5)
    precondition(events[first...].map(\.type) == [
      .rightMouseDown, .otherMouseDown, .leftMouseDown, .leftMouseDragged, .leftMouseUp,
      .leftMouseDown, .leftMouseDragged, .leftMouseUp, .rightMouseDragged, .rightMouseUp, .otherMouseDragged,
    ])
    precondition(events.last!.getIntegerValueField(.mouseEventButtonNumber) == 3)
    send(6, key: 4)
    now += 1.9
    input.checkDrag()
    precondition(events.last!.type == .otherMouseDown)
    now += 0.2
    input.checkDrag()
    precondition(events.suffix(2).map { $0.getIntegerValueField(.mouseEventButtonNumber) } == [3, 4])
    precondition(events.suffix(2).allSatisfy { $0.type == .otherMouseUp })
    send(1, 5)
    precondition(events.last!.type == .mouseMoved)
    now += 1
    for expected: Int64 in [1, 2] {
      send(6)
      send(7)
      precondition(events.suffix(2).allSatisfy {
        $0.getIntegerValueField(.mouseEventClickState) == expected
      })
    }
    // A desktop HID chord holds Command until the final up. A dropped
    // connection must also raise any non-modifier still held.
    send(11, key: 227, mods: 1)
    send(11, key: 6, mods: 1)
    send(11, key: 6, mods: 1)
    precondition(events.last!.flags.contains(.maskCommand))
    precondition(events.last!.getIntegerValueField(.keyboardEventAutorepeat) == 1)
    send(12, key: 6, mods: 1)
    input.finish()
    precondition(events.suffix(5).map { $0.getIntegerValueField(.keyboardEventKeycode) }
      == [55, 8, 8, 8, 55])
    precondition(events.suffix(2).allSatisfy { $0.type == .keyUp || $0.type == .flagsChanged })
    let releasedKeys = events.count
    send(12, key: 227)
    precondition(events.count == releasedKeys)
    // A click lands on the pixel the viewer clicked, on a display in its size at
    // 1x and 2x: every pixel, across and down, to the point that holds it.
    for (wide, high, scale) in [(3440, 1440, 1), (5120, 1440, 1), (1920, 1080, 1), (3024, 1964, 2), (2304, 1536, 2), (2008, 2854, 2)] {
      var at = CGPoint.zero
      let own = DesktopInput(CGRect(x: 0, y: 0, width: wide / scale, height: high / scale), cursor: .zero) { at = $0.location }
      for i in 0..<max(wide, high) {
        let x = min(i, wide - 1), y = min(i, high - 1)
        own.apply(Action(kind: 8, x: Int32(x * 65535 / (wide - 1)), y: Int32(y * 65535 / (high - 1)), phase: 0, momentum: 0, key: 0, modifiers: 0, input_seq: 0))
        precondition(abs(at.x * CGFloat(scale) - CGFloat(x)) <= CGFloat(scale) && abs(at.y * CGFloat(scale) - CGFloat(y)) <= CGFloat(scale), "\(wide)x\(high) at \(scale)x: \(x),\(y) went to \(at)")
        // Exactly that one where a point is a pixel: a program that cuts the fraction off must not see the one before.
        precondition(scale > 1 || (Int(at.x) == x && Int(at.y) == y), "\(wide)x\(high): \(x),\(y) went to \(at)")
      }
    }
    // A silent link never calls apply again. Exercise the actual timer too.
    var released = false
    let silent = DesktopInput(input.bounds, cursor: .zero, clickInterval: 0.5) {
      if $0.type == .leftMouseUp { released = true }
    }
    var down = Action()
    down.kind = 6
    let start = CACurrentMediaTime()
    silent.apply(down)
    while !released && CACurrentMediaTime() - start < 4 {
      RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02))
    }
    precondition(released && CACurrentMediaTime() - start >= 2)
    print("Silent drag released after", CACurrentMediaTime() - start, "seconds")
    print(
      "Passed exit, signals, capture failure, watchdog, headless, lock, clicks, gamepads, keyboard and viewport checks. No events posted."
    )
  }
}
