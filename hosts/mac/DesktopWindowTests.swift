// Compile in place of Host.swift for a signed Trial bundle. Local NSWindow
// dispatch only. No capture, accessibility, activation, or global event post.
import AppKit

@MainActor final class Receiver: NSView {
  var events = [(NSEvent.EventType, Int, Double)]()
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
  private func record(_ e: NSEvent) {
    precondition(e.window === window && bounds.contains(e.locationInWindow))
    events.append((e.type, e.clickCount, CACurrentMediaTime()))
    print(
      "received", e.type.rawValue, e.clickCount, e.locationInWindow, events.last!.2)
  }
  override func mouseDown(with e: NSEvent) { record(e) }
  override func mouseUp(with e: NSEvent) { record(e) }
  override func mouseDragged(with e: NSEvent) { record(e) }
  override func rightMouseDown(with e: NSEvent) { record(e) }
  override func rightMouseDragged(with e: NSEvent) { record(e) }
  override func rightMouseUp(with e: NSEvent) { record(e) }
  override func otherMouseDown(with e: NSEvent) { record(e) }
  override func otherMouseUp(with e: NSEvent) { record(e) }
}

@main struct WindowTests {
  @MainActor static func main() {
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    let rect = NSRect(x: 0, y: 0, width: 320, height: 180)
    let w = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
    let receiver = Receiver(frame: rect)
    w.contentView = receiver
    w.ignoresMouseEvents = true
    w.alphaValue = 0
    w.orderFrontRegardless()
    let sink = DesktopInput(rect, cursor: NSPoint(x: 100, y: 90)) { cg in
      let p = cg.location
      guard rect.contains(p),
        let type = NSEvent.EventType(rawValue: UInt(cg.type.rawValue)),
        let event = NSEvent.mouseEvent(
          with: type, location: NSPoint(x: p.x, y: rect.height - p.y),
          modifierFlags: [], timestamp: CACurrentMediaTime(), windowNumber: w.windowNumber,
          context: nil, eventNumber: 0,
          clickCount: Int(cg.getIntegerValueField(.mouseEventClickState)),
          pressure: 1)
      else { exit(2) }
      // The window-local AppKit constructor takes a type but no button
      // number. Check that field on the original event before dispatch.
      let button = cg.getIntegerValueField(.mouseEventButtonNumber)
      let expected: Int64
      switch type {
      case .otherMouseDown, .otherMouseUp: expected = 2
      case .rightMouseDown, .rightMouseDragged, .rightMouseUp: expected = 1
      default: expected = 0
      }
      guard button == expected else { exit(3) }
      print("CG button", button)
      w.sendEvent(event)
    }
    func send(_ kind: Int32, _ key: UInt16 = 0, _ x: Int32 = 0) {
      var a = Action()
      a.kind = kind
      a.key = key
      a.x = x
      sink.apply(a)
    }
    func wait(_ seconds: Double) { RunLoop.main.run(until: Date(timeIntervalSinceNow: seconds)) }
    send(2)
    wait(0.08)
    send(2)
    send(6, 1)
    send(1, 0, 20)
    send(7, 1)
    send(2, 2)
    send(6)
    send(1, 0, 30)
    for _ in 0..<10 {
      wait(0.5)
      send(1)
      print("heartbeat", CACurrentMediaTime())
    }
    let last = CACurrentMediaTime()
    wait(2.35)
    let events = receiver.events
    w.orderOut(nil)
    let expected: [NSEvent.EventType] = [
      .leftMouseDown, .leftMouseUp, .leftMouseDown, .leftMouseUp,
      .rightMouseDown, .rightMouseDragged, .rightMouseUp, .otherMouseDown, .otherMouseUp,
      .leftMouseDown, .leftMouseDragged, .leftMouseUp,
    ]
    guard events.map({ $0.0 }) == expected, events[2].1 == 2, events[3].1 == 2,
      last - events[10].2 >= 5, (1.98...2.25).contains(events[11].2 - last)
    else {
      print("FAIL", events)
      exit(1)
    }
    print(
      "PASS double-click, right drag, middle click, held for", last - events[10].2,
      "seconds, watchdog after", events[11].2 - last)
  }
}
