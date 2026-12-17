// Three windows of the trial's own: a large one, a small one that moves at the
// display's rate, and one in full screen. They say where they are on every change.
import AppKit

final class Keyed: NSWindow { override var canBecomeKey: Bool { true } }

@main @MainActor final class Probe: NSObject, NSApplicationDelegate {
  var windows: [NSWindow] = []
  let bar = NSView(frame: CGRect(x: 0, y: 0, width: 40, height: 300))
  var link: CADisplayLink?

  static func main() {
    setvbuf(stdout, nil, _IOLBF, 0)
    let app = NSApplication.shared, probe = Probe()
    app.delegate = probe
    app.setActivationPolicy(.regular)
    withExtendedLifetime(probe) { app.run() }
  }
  /// A page of drawn text that scrolls at the display's rate and covers the screen.
  let page = CALayer()
  func scroll() {
    let w = NSWindow(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: false)
    w.level = .statusBar
    w.contentView!.wantsLayer = true
    let size = CGSize(width: 3440, height: 3000)
    page.contents = NSImage(size: size, flipped: true) { r in
      NSColor.white.setFill()
      r.fill()
      let words = ["scroll", "picture", "sharp", "the", "of", "frame", "window", "a", "delay", "moves", "line", "text"]
      for y in stride(from: 8, to: 2990, by: 22) {
        let line = (0..<70).map { words[(y * 7 + $0 * $0 * 5 + $0 * 3) % words.count] }.joined(separator: " ")
        line.draw(at: CGPoint(x: 24, y: y), withAttributes: [.font: NSFont.systemFont(ofSize: 15), .foregroundColor: NSColor.black])
      }
      return true
    }
    page.frame = CGRect(origin: .zero, size: size)
    w.contentView!.layer!.addSublayer(page)
    windows = [w]
    let fit: @MainActor () -> Void = { if let f = NSScreen.screens.first?.frame { w.setFrame(f, display: true); w.orderFrontRegardless(); self.say("screens") } }
    fit()
    NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in
      MainActor.assumeIsolated { fit() }
    }
    link = w.contentView!.displayLink(target: self, selector: #selector(roll))
    link?.add(to: .main, forMode: .common)
  }
  /// A white window over the whole screen that says what input it gets, in the
  /// screen's points from the top left, and paints a red square at each click.
  func listen() {
    let w = Keyed(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: false)
    w.level = .statusBar
    w.backgroundColor = .white
    w.acceptsMouseMovedEvents = true
    w.contentView!.wantsLayer = true
    let spot = CALayer()
    spot.backgroundColor = CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1)
    w.contentView!.layer!.addSublayer(spot)
    windows = [w]
    let fit: @MainActor () -> Void = {
      guard let f = NSScreen.screens.first?.frame else { return }
      spot.isHidden = true
      w.setFrame(f, display: true)
      NSApp.activate(ignoringOtherApps: true)
      w.makeKeyAndOrderFront(nil)
      self.say("screens")
    }
    fit()
    NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in
      MainActor.assumeIsolated { fit() }
    }
    NSEvent.addLocalMonitorForEvents(matching: [.mouseMoved, .leftMouseDown, .leftMouseUp, .leftMouseDragged, .rightMouseDown, .rightMouseUp,
      .otherMouseDown, .otherMouseUp, .scrollWheel, .keyDown, .keyUp]) { e in
      let at = e.cgEvent?.location ?? .zero
      var line = "INPUT \(e.type.rawValue) \(Int(at.x.rounded())) \(Int(at.y.rounded()))"
      switch e.type {
      case .keyDown, .keyUp: line += " key \(e.keyCode) \(e.characters ?? "")"
      case .scrollWheel: line += " scroll \(Int(e.scrollingDeltaX)) \(Int(e.scrollingDeltaY))"
      default: line += " button \(e.buttonNumber) clicks \([.mouseMoved, .leftMouseDragged].contains(e.type) ? 0 : e.clickCount)"
      }
      print(line)
      if e.type == .leftMouseDown {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        spot.isHidden = false
        spot.frame = CGRect(x: at.x - 10, y: w.frame.height - at.y - 10, width: 20, height: 20)
        CATransaction.commit()
      }
      return nil
    }
  }
  var turns = 0
  @objc func roll(_ l: CADisplayLink) {
    turns += 1
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    page.position = CGPoint(x: 1720, y: 1500 - CGFloat(turns * 5 % 1500))
    CATransaction.commit()
  }
  func applicationDidFinishLaunching(_: Notification) {
    if CommandLine.arguments.contains("--page") { return scroll() }
    if CommandLine.arguments.contains("--input") { return listen() }
    for (name, frame) in [("large", CGRect(x: 60, y: 80, width: 1700, height: 850)), ("small", CGRect(x: 900, y: 300, width: 420, height: 300)),
      ("full", CGRect(x: 200, y: 200, width: 800, height: 600))] {
      let w = NSWindow(contentRect: frame, styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
      w.title = "Laminar trial \(name)"
      w.collectionBehavior = .fullScreenPrimary
      w.isReleasedWhenClosed = false
      w.orderFront(nil)
      windows.append(w)
    }
    // In front, so the trial's one key press can only reach this program.
    NSApp.activate(ignoringOtherApps: true)
    windows[0].makeKeyAndOrderFront(nil)
    windows[1].orderFront(nil)
    bar.wantsLayer = true
    bar.layer?.backgroundColor = NSColor.systemTeal.cgColor
    windows[1].contentView!.addSubview(bar)
    link = windows[1].contentView!.displayLink(target: self, selector: #selector(move))
    link?.add(to: .main, forMode: .common)
    if CommandLine.arguments.contains("--full") { windows[2].toggleFullScreen(nil) }
    NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { _ in
      MainActor.assumeIsolated { self.say("screens") }
    }
    Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in MainActor.assumeIsolated { self.say("now") } }
  }
  @objc func move(_ l: CADisplayLink) { bar.frame.origin.x = CGFloat(Int(l.timestamp * 300) % 380) }
  func say(_ why: String) {
    let screens = NSScreen.screens.map { "\(Int($0.frame.width))x\(Int($0.frame.height))@\($0.maximumFramesPerSecond)x\(Int($0.backingScaleFactor))" }
    let at = windows.map { "\(Int($0.frame.minX)),\(Int($0.frame.minY)) \(Int($0.frame.width))x\(Int($0.frame.height))\($0.styleMask.contains(.fullScreen) ? " full" : "")" }
    print(String(format: "%.2f", CACurrentMediaTime()), why, screens, at)
  }
}
