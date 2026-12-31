// Compile with -D UI_TEST -D VIEWER and HostMenu, without Host.swift.
// Only our unshown window backing stores are read. No live session or discovery.
import SwiftUI
import MetalKit

/// Stands in for the host's own: nobody is watching.
enum Host { static let serving = false }

// Draws as the key window although the harness can't take focus from the user's app.
private final class KeyWindow: NSWindow {
  override var isKeyWindow: Bool { true }
  override var isMainWindow: Bool { true }
  override var canBecomeKey: Bool { true }
}

private final class OffscreenWindow: NSWindow {
  override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

@main @MainActor struct MacUITests {
  static var scheme = ColorScheme.dark
  static let hostShots: Set = ["ready", "ask", "ask-again", "let-in", "remove-added", "watching", "devices", "devices-many", "remove", "paired"]
  // Real screenshots need the window on screen: the sidebar's glass, the key
  // window's accent colour and sheets are composited by the window server.
  // Opt in with LAMINAR_ONSCREEN=1 (shows windows briefly; needs Screen Recording).
  static let onscreen = ProcessInfo.processInfo.environment["LAMINAR_ONSCREEN"] == "1"
  static var backdrop: AnyView?
  // LAMINAR_SHEET=1, only the pictures, in
  // both appearances, as the window server draws them. Its windows come on the
  // screen, so it runs in the virtual Mac. A picture of our own windows needs no permission.
  /// LAMINAR_ONLY=begin,empty takes only those.
  static let only = (ProcessInfo.processInfo.environment["LAMINAR_ONLY"] ?? "").split(separator: ",").map(String.init)
  static let sheet = ProcessInfo.processInfo.environment["LAMINAR_SHEET"] == "1"
  static func picture(of windows: [NSWindow]) -> CGImage? {
    typealias Make = @convention(c) (CGRect, CFArray, UInt32) -> Unmanaged<CGImage>?
    guard let make = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImageFromArray") else { return nil }
    var ids = windows.map { UnsafeRawPointer(bitPattern: UInt($0.windowNumber)) }
    let list = CFArrayCreate(nil, &ids, ids.count, nil)!
    return unsafeBitCast(make, to: Make.self)(.null, list, 1 | 8)?.takeRetainedValue() // without shadows, at full sharpness
  }
  static func shoot(_ name: String, _ root: some View, size: CGSize?, settle: Double = 0.2) throws {
    let screen = NSScreen.main!.visibleFrame
    func host(_ view: some View, _ size: CGSize) -> NSWindow {
      let hosting = NSHostingView(rootView: view.environment(\.colorScheme, scheme).environment(\.controlActiveState, .key))
      hosting.sceneBridgingOptions = [.toolbars]
      let window = KeyWindow(contentRect: NSRect(origin: .zero, size: size),
                            styleMask: [.titled, .resizable, .closable, .miniaturizable, .fullSizeContentView],
                            backing: .buffered, defer: false)
      window.title = "Laminar"
      window.titleVisibility = .hidden
      window.toolbarStyle = .unified
      window.appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)
      window.contentView = hosting
      window.isRestorable = false
      window.isReleasedWhenClosed = false
      window.level = NSWindow.Level(rawValue: NSWindow.Level.floating.rawValue + 1)
      return window
    }
    let parentRoot: AnyView = size == nil ? (backdrop ?? AnyView(Color.clear)) : AnyView(root)
    let window = host(parentRoot, size ?? CGSize(width: 860, height: 580))
    window.setFrameOrigin(NSPoint(x: screen.minX + 80, y: screen.maxY - window.frame.height - 80))
    // A plain backdrop so other windows on the desk don't show in the shot.
    let region = window.frame.insetBy(dx: -40, dy: -40)
    let backdrop = NSWindow(contentRect: region, styleMask: .borderless, backing: .buffered, defer: false)
    backdrop.backgroundColor = scheme == .dark ? NSColor(white: 0.16, alpha: 1) : NSColor(white: 0.86, alpha: 1)
    backdrop.level = .floating
    backdrop.isReleasedWhenClosed = false
    backdrop.orderFront(nil)
    NSApp.activate()
    window.makeKeyAndOrderFront(nil)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
    NSApp.activate()
    window.makeKey()
    var sheet: NSWindow?
    if size == nil {
      let content = NSHostingController(rootView: root.environment(\.colorScheme, scheme).environment(\.controlActiveState, .key))
      let panel = KeyWindow(contentViewController: content)
      panel.appearance = window.appearance
      sheet = panel
      window.beginSheet(panel)
    }
    RunLoop.main.run(until: Date(timeIntervalSinceNow: Self.sheet ? max(0.5, settle) : 1.2))
    if Self.sheet {
      // Where the traffic lights are, in points from the window's top left.
      if let close = window.standardWindowButton(.closeButton), let bar = close.superview {
        let at = bar.convert(close.frame, to: nil)
        let line = "\(name) \(Int(at.minX.rounded())) \(Int((window.frame.height - at.maxY).rounded()))\n"
        let file = URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent("lights.txt")
        if let handle = try? FileHandle(forWritingTo: file) { handle.seekToEndOfFile(); handle.write(Data(line.utf8)); try? handle.close() }
        else { try? Data(line.utf8).write(to: file) }
      }
      // Whatever else this program shows with it: a sheet, an alert, a menu.
      let all = NSApp.windows.filter { $0.isVisible && $0 !== backdrop && $0.frame.intersects(window.frame) }
      // The menu bar's window hangs from the menu bar, not from a window.
      let front = all.filter { w in !name.hasPrefix("guide-") && !hostShots.contains(String(name[..<name.lastIndex(of: "-")!])) || w !== window }.sorted { $0.orderedIndex < $1.orderedIndex }
      if let image = picture(of: front) {
        try NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])!
          .write(to: URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent(name + ".png"))
        print(name, image.width, image.height)
      } else { print("no picture of", name) }
      for w in all where w !== window && w !== sheet { w.orderOut(nil) }
      if let sheet { window.endSheet(sheet) }
      window.orderOut(nil)
      backdrop.orderOut(nil)
      return
    }
    let frame = window.frame.insetBy(dx: -32, dy: -32)
    backdrop.setFrame(frame.insetBy(dx: -8, dy: -8), display: true)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
    let top = NSScreen.screens[0].frame.maxY - frame.maxY
    let path = URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent(name + ".png").path
    let shot = Process()
    shot.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    shot.arguments = ["-x", "-R\(Int(frame.minX)),\(Int(top)),\(Int(frame.width)),\(Int(frame.height))", path]
    try shot.run()
    shot.waitUntilExit()
    if let sheet { window.endSheet(sheet) }
    window.orderOut(nil)
    backdrop.orderOut(nil)
    print(name, "on screen", frame.size)
  }
  static func snapshot(_ name: String, _ root: some View, size: CGSize? = nil, settle: Double = 0.2) throws {
    if !only.isEmpty && !only.contains(name) { return }
    if sheet {
      // A bar that a tap opens can't be opened twice, and looks the same in both.
      let kept = scheme
      for each in size?.width == 960 ? [kept] : [.dark, .light] {
        scheme = each
        let name = name + (each == .dark ? "-dark" : "-light")
        if !FileManager.default.fileExists(atPath: CommandLine.arguments[1] + "/" + name + ".png") { try shoot(name, root, size: size, settle: settle) }
      }
      scheme = kept
      return
    }
    if onscreen && !hostShots.contains(name) {
      return try shoot(name + (scheme == .dark ? "-dark" : "-light"), root, size: size)
    }
    let native = true
    let scheme = native ? Self.scheme : .dark
    let name = native ? name + (scheme == .dark ? "-dark" : "-light") : name
    last?.contentView = nil
    let view = NSHostingView(rootView: root.environment(\.colorScheme, scheme))
    view.sceneBridgingOptions = [.toolbars]
    let rect = NSRect(origin: CGPoint(x: -30000, y: -30000), size: size ?? view.fittingSize)
    let window = OffscreenWindow(contentRect: rect, styleMask: size == nil ? .borderless : [.titled, .resizable, .closable, .miniaturizable], backing: .buffered, defer: false)
    window.title = ["puck", "stream", "reconnecting"].contains(name) ? "Workshop" : "Laminar"
    if native {
      if size != nil {
        window.styleMask.insert(.fullSizeContentView)
        window.toolbarStyle = .unified
      }
      window.appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)
      window.backgroundColor = .windowBackgroundColor
    } else {
      window.titlebarAppearsTransparent = true
      window.titlebarSeparatorStyle = .none
      window.backgroundColor = NSColor(Color.abyss)
      window.appearance = NSAppearance(named: .darkAqua)
    }
    window.contentView = view
    window.isRestorable = false
    window.setFrameOrigin(rect.origin)
    view.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: settle))
    view.layoutSubtreeIfNeeded()
    guard !window.isVisible && !NSScreen.screens.contains(where: { $0.frame.intersects(window.frame) }) else {
      print("Skipped", name, window.frame)
      exit(1)
    }
    let surface = size == nil ? view : view.superview!
    let bitmap = surface.bitmapImageRepForCachingDisplay(in: surface.bounds)!
    surface.cacheDisplay(in: surface.bounds, to: bitmap)
    try bitmap.representation(using: .png, properties: [:])!.write(
      to: URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent(name + ".png"))
    print(name, view.bounds.size)
    last = window
  }
  /// The controls of every picture listen to the same link: those of the one
  /// before would answer this one's menu too, and close it again.
  static var last: NSWindow?

  /// The first size asked of a computer is the stream window's real inside,
  /// so the computer makes its desktop once (a PC made two from a 1440x900
  /// screen: 1280x768 asked, 1280x762 two seconds later).
  static func firstSize() {
    precondition(Link.standardInside(CGRect(x: 0, y: 76, width: 1440, height: 794)) == CGSize(width: 1280, height: 762))
    precondition(Link.standardInside(CGRect(x: 0, y: 90, width: 1920, height: 960)) == CGSize(width: 1280, height: 768))
    // A real window at the default size, as AppKit fits it to this screen.
    guard let screen = NSScreen.main else { return }
    let window = NSWindow(contentRect: .zero, styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: true)
    let wanted = NSRect(x: screen.visibleFrame.minX, y: screen.visibleFrame.maxY - 800, width: 1280, height: 800)
    window.setFrame(window.constrainFrameRect(wanted, to: screen).intersection(screen.visibleFrame), display: false)
    let inside = window.contentLayoutRect.size
    precondition(inside == Link.streamSize(nil), "first size \(Link.streamSize(nil)), window inside \(inside)")
    print("first size asked = window inside, \(inside.width)x\(inside.height)")
  }
  /// The panel beside System Settings. Nothing is opened or asked.
  static func guideShots() throws {
    let now = OperatingSystemVersion(majorVersion: 27, minorVersion: 3, patchVersion: 0)
    let before = OperatingSystemVersion(majorVersion: 27, minorVersion: 2, patchVersion: 0)
    // Sizes of macOS 27.3's dialogs, from AccessGuide's runs in a virtual Mac.
    let choice = CGSize(width: 540, height: 338), warnings = CGSize(width: 540, height: 520)
    let password = CGSize(width: 260, height: 360), quit = CGSize(width: 260, height: 240)
    let control = GuidePlan.of("control", now), screen = GuidePlan.of("screen", now)
    precondition(control.steps.count == 4 && GuidePlan.of("control", before).steps.count == 2 && screen.steps.count == 3)
    precondition(control.step(GuideScene()) == 0 && control.step(GuideScene(menu: true)) == 0)
    precondition(control.step(GuideScene(sheets: [choice])) == 1 && control.step(GuideScene(sheets: [warnings])) == 2)
    precondition(control.step(GuideScene(sheets: [password, warnings])) == 3)
    precondition(control.step(GuideScene(sheets: [CGSize(width: 700, height: 200)])) == nil)
    precondition(screen.step(GuideScene(sheets: [password])) == 1 && screen.step(GuideScene(sheets: [quit])) == 2)
    // The panel never covers the window or a dialog.
    let area = CGRect(x: 0, y: 0, width: 1512, height: 940), size = CGSize(width: 300, height: 430)
    for main in [CGRect(x: 100, y: 200, width: 715, height: 640), CGRect(x: 790, y: 200, width: 715, height: 640), CGRect(x: 400, y: 100, width: 715, height: 640)] {
      let sheet = CGRect(x: main.midX - 270, y: main.midY - 169, width: 540, height: 338)
      let spot = PermissionGuide.spot(size, avoiding: [main, sheet], in: area)
      precondition(area.contains(spot) && !spot.intersects(main) && !spot.intersects(sheet))
    }
    precondition(area.contains(PermissionGuide.spot(size, avoiding: [area], in: area)))
    let guide = PermissionGuide(app: ShareFiles(environment: [:]).engine)
    guide.version = now
    guide.begin("control")
    let start = Date()
    guide.take(GuideScene(sheets: [warnings]), now: start)
    precondition(guide.step == 2)
    guide.take(GuideScene(), now: start.addingTimeInterval(1))
    precondition(guide.step == 2) // a moment between two dialogs
    guide.take(GuideScene(), now: start.addingTimeInterval(2))
    precondition(guide.step == 0) // cancelled
    for each in [ColorScheme.dark, .light] {
      scheme = each
      for (name, scene) in [("start", GuideScene()), ("file", GuideScene(picker: true)), ("choice", GuideScene(sheets: [choice])),
                            ("warnings", GuideScene(sheets: [warnings])), ("password", GuideScene(sheets: [password]))] {
        guide.begin("control")
        guide.take(scene)
        try snapshot("guide-control-\(name)", GuideCard(guide: guide, plan: control))
      }
      guide.begin("control")
      guide.missing([ShareStep(id: "control", limited: true)])
      try snapshot("guide-control-limited", GuideCard(guide: guide, plan: control))
      guide.missing([ShareStep(id: "control")])
      guide.begin("screen")
      try snapshot("guide-screen", GuideCard(guide: guide, plan: screen))
      try snapshot("guide-control-before", GuideCard(guide: guide, plan: .of("control", before)))
    }
    guide.end()
    scheme = .dark
  }

  /// The Sessions list and page, from a folder of session logs
  /// (LAMINAR_HISTORY_DIR, with LAMINAR_HISTORY_PEER), and Settings.
  static func sessionShots(_ link: Link) throws {
    for each in [ColorScheme.dark, .light] {
      scheme = each
      try snapshot("settings", SettingsView(link: link).frame(width: 520), size: CGSize(width: 520, height: 640))
    }
    guard let dir = ProcessInfo.processInfo.environment["LAMINAR_HISTORY_DIR"],
          let peer = ProcessInfo.processInfo.environment["LAMINAR_HISTORY_PEER"].flatMap({ UInt64($0) }) else { return }
    let reader = HistoryReader(folder: URL(fileURLWithPath: dir), peer: peer)
    nonisolated(unsafe) var sessions: [PastSession] = []
    let done = DispatchSemaphore(value: 0)
    Task.detached { sessions = await reader.sessions(); done.signal() }
    done.wait()
    precondition(!sessions.isEmpty, "no sessions in \(dir)")
    let size = CGSize(width: 1100, height: 760)
    for each in [ColorScheme.dark, .light] {
      scheme = each
      try snapshot("sessions", NavigationStack { HistoryList(title: "Workshop", reader: reader, initial: sessions) }, size: size)
      // In the panel beside the sidebar: all of the longest one, and its worst part.
      let nothing = HistoryReader(folder: URL.temporaryDirectory.appendingPathComponent("none"), peer: 1)
      try snapshot("sessions-none", NavigationStack { HistoryList(title: "Workshop", reader: nothing, initial: []) }, size: size)
      let long = sessions.max { $0.length < $1.length }!, panel = CGSize(width: 860, height: 760)
      try snapshot("session", HistoryPageBody(title: "Workshop", session: long, reader: reader, pointer: CGPoint(x: 0.52, y: 0.5)), size: panel, settle: 2)
      if let r = long.verdict.rough.first(where: { $0.rank == 0 }) {
        try snapshot("session-part", HistoryPageBody(title: "Workshop", session: long, reader: reader, initial: (r.from - 60)...(r.to + 60), pointer: CGPoint(x: 0.9, y: 0.3)), size: panel, settle: 2)
      }
      try snapshot("session-narrow", HistoryPageBody(title: "Workshop", session: long, reader: reader), size: CGSize(width: 390, height: 1100), settle: 2)
    }
  }

  /// The app's whole window with a computer's sessions opened as a click does,
  /// and pictures 30 ms apart on the way: LAMINAR_ONSCREEN=1, and the logs as above.
  static func sessionWindow(_ list: some View, _ computer: Computer) throws {
    let env = ProcessInfo.processInfo.environment
    guard let dir = env["LAMINAR_HISTORY_DIR"], let peer = env["LAMINAR_HISTORY_PEER"].flatMap({ UInt64($0) }) else { return }
    let reader = HistoryReader(folder: URL(fileURLWithPath: dir), peer: peer)
    HistoryReader.open[computer.historyPeer] = reader
    nonisolated(unsafe) var sessions: [PastSession] = []
    let done = DispatchSemaphore(value: 0)
    Task.detached { sessions = await reader.sessions(); done.signal() }
    done.wait()
    HistoryPage.pointer = CGPoint(x: 0.52, y: 0.5)
    // The window alone, whatever else is on the screen.
    func picture(_ name: String) {
      guard let window = NSApp.windows.first(where: { $0.isVisible && $0 is KeyWindow }) else { return }
      let shot = Process()
      shot.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
      shot.arguments = ["-x", "-o", "-l\(window.windowNumber)", CommandLine.arguments[1] + "/" + name + ".png"]
      try? shot.run()
    }
    let long = sessions.max { $0.length < $1.length }!
    for each in [ColorScheme.dark, .light] {
      scheme = each
      for (name, steps) in [("window-computer", 0), ("window-sessions", 1), ("window-session", 2)] {
        for step in 0..<steps {
          DispatchQueue.main.asyncAfter(deadline: .now() + 0.4 + 0.4 * Double(step)) {
            NotificationCenter.default.post(name: .init("open sessions"), object: step == 0 ? nil : long)
          }
          // Anything that glides shows between these.
          for tick in 1...8 where step == steps - 1 {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4 + 0.4 * Double(step) + 0.03 * Double(tick)) {
              picture("\(name)-\(each == .dark ? "dark" : "light")-\(tick)")
            }
          }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { picture("\(name)-\(each == .dark ? "dark" : "light")-alone") }
        try shoot(name + (scheme == .dark ? "-dark" : "-light"), list, size: CGSize(width: 1100, height: 760))
      }
    }
  }

  /// Opens a computer's sessions, or one of them, as clicks do.
  static func goBack(_ session: PastSession?, alone: Bool) async {
    func wait(_ s: Double) async { try? await Task.sleep(for: .seconds(s)) }
    func all<V: NSView>(_ view: NSView?, _ kind: V.Type) -> [V] {
      guard let view else { return [] }
      return (view as? V).map { [$0] } ?? [] + view.subviews.flatMap { all($0, kind) }
    }
    await wait(0.6) // until its window shows
    guard let window = NSApp.windows.first(where: { $0.isVisible && $0 is KeyWindow }) ?? (sheet ? nil : NSApp.windows.last { $0 is OffscreenWindow }) else { return }
    if alone, let split = all(window.contentView, NSSplitView.self).first?.delegate as? NSSplitViewController {
      split.splitViewItems.first?.isCollapsed = true
    }
    await wait(0.2)
    NotificationCenter.default.post(name: .init("open sessions"), object: nil)
    await wait(0.6)
    if let session { NotificationCenter.default.post(name: .init("open sessions"), object: session) }
  }

  static func windowShots(_ computers: Computers, _ live: Sessions, _ mac: Computer, _ pc: Computer) throws {
    // Every page of the window at its smallest, first and a large size: the
    // traffic lights and the sidebar must not move between them.
    let pages: [(String, Computers, String?)] = [("computer", computers, mac.id), ("pc", computers, pc.id), ("this-mac", computers, ComputerList.thisMac), ("settings", computers, ComputerList.settingsPage),
      ("none", Computers(saved: [], nearby: [], reachable: [:], local: .notAsked), nil)]
    for (page, model, initial) in pages {
      for (size, w, h) in [("small", 680.0, 460.0), ("first", 860.0, 620.0), ("large", 1280.0, 860.0)] {
        try snapshot("win-\(page)-\(size)", ComputerList(computers: model, sessions: live, size: .constant(0), scale: .constant(1), connect: { _, _, _ in }, initial: initial),
                     size: CGSize(width: w, height: h), settle: 0.8)
      }
    }
    // And the two with a Back button, with the sidebar and without.
    let env = ProcessInfo.processInfo.environment
    guard let dir = env["LAMINAR_HISTORY_DIR"], let peer = env["LAMINAR_HISTORY_PEER"].flatMap({ UInt64($0) }) else { return }
    let reader = HistoryReader(folder: URL(fileURLWithPath: dir), peer: peer)
    HistoryReader.open[mac.historyPeer] = reader
    nonisolated(unsafe) var sessions: [PastSession] = []
    let done = DispatchSemaphore(value: 0)
    Task.detached { sessions = await reader.sessions(); done.signal() }
    done.wait()
    let long = sessions.max { $0.length < $1.length }!
    for (size, w, h) in [("small", 680.0, 460.0), ("first", 860.0, 620.0), ("large", 1280.0, 860.0)] {
      for page in ["sessions", "session"] {
        for state in size == "first" ? ["", "-alone"] : [""] {
          try snapshot("win-\(page)\(state)-\(size)",
            ComputerList(computers: computers, sessions: live, size: .constant(0), scale: .constant(1), connect: { _, _, _ in }, initial: mac.id)
              .task { await goBack(page == "session" ? long : nil, alone: state == "-alone") },
            size: CGSize(width: w, height: h), settle: 2.4)
        }
      }
    }
  }

  static func markTest() {
    var closed = 0
    FlowShape().path(in: CGRect(x: 0, y: 0, width: 40, height: 30)).forEach {
      if case .closeSubpath = $0 { closed += 1 }
    }
    precondition(closed == 4)
    // Under load ImageRenderer now and then hands back a picture before the
    // mark is drawn in it, so read until two renders agree.
    func pixels(_ state: LinkState, _ height: CGFloat, _ time: Double?) -> Data {
      var last = once(state, height, time)
      for _ in 0..<6 {
        let next = once(state, height, time)
        if next == last { return next }
        last = next
      }
      preconditionFailure("the mark renders differently each time")
    }
    func once(_ state: LinkState, _ height: CGFloat, _ time: Double?) -> Data {
      let frame = FlowFrame(state: state, height: height, time: time)
      let renderer = ImageRenderer(content: frame.environment(\.colorScheme, .dark).background(Color.abyss))
      renderer.scale = 2
      // Compare pixels directly. PNG metadata can differ across a clock tick.
      let bitmap = NSBitmapImageRep(cgImage: renderer.cgImage!)
      var pixels = Data()
      for row in 0..<bitmap.pixelsHigh {
        pixels.append(bitmap.bitmapData! + row * bitmap.bytesPerRow,
                      count: bitmap.pixelsWide * bitmap.bitsPerPixel / 8)
      }
      return pixels
    }
    // These renders are pure functions of state, size and time, so a real
    // change differs every time. One mismatch in a thousand-odd runs was seen
    // and never reproduced (1,000+ comparisons, also six at once): render
    // again before failing, and say so, so a one-off can't fail the run.
    func same(_ a: () -> Data, _ b: () -> Data, _ what: String) -> Bool {
      for attempt in 0..<3 {
        let (x, y) = (a(), b())
        if x == y { return true }
        let differing = zip(x, y).enumerated().filter { $0.element.0 != $0.element.1 }.map(\.offset)
        let rowBytes = x.count / max(1, Int(54 * 2))
        let rows = Set(differing.map { $0 / max(1, rowBytes) }), columns = Set(differing.map { ($0 % max(1, rowBytes)) / 4 })
        print("markTest: \(what) differs in \(differing.count) bytes (attempt \(attempt + 1)),",
              "rows \(rows.min() ?? 0)–\(rows.max() ?? 0), columns \(columns.min() ?? 0)–\(columns.max() ?? 0) of \(rowBytes / 4);",
              "max step \(zip(x, y).map { abs(Int($0) - Int($1)) }.max() ?? 0); first render \(x.count) vs \(y.count) bytes")
      }
      return false
    }
    for state in [LinkState.streaming, .connecting, .adapting] {
      let period = state.sweepPeriod!
      let middle = period * 0.33
      precondition(same({ pixels(state, 12, middle) }, { pixels(state, 12, nil) }, "\(state) 12 pt: no sheen below 14 pt"))
      precondition(pixels(state, 14, middle) != pixels(state, 14, nil))
      precondition(same({ pixels(state, 54, period * 0.8) }, { pixels(state, 54, nil) }, "\(state) 54 pt: sheen gone by 0.8"))
    }
    precondition(pixels(.reconnecting, 12, 0) != pixels(.reconnecting, 12, 0.8))
    precondition(pixels(.asleep, 16, nil) == pixels(.unreachable, 16, nil))
    precondition(pixels(.ready, 16, nil) != pixels(.unreachable, 16, nil))
  }

  /// Keys typed into a stream window reach the computer: space, return,
  /// tab and the arrows, with the bar closed, after it was open, and after a
  /// click on the picture, through the window as AppKit routes them.
  static func streamKeysTest() throws {
    let link = Link()
    link.active = true
    link.controlling = true
    let window = KeyWindow(contentRect: NSRect(x: -30000, y: -30000, width: 1280, height: 800),
      styleMask: [.titled, .resizable, .closable, .miniaturizable], backing: .buffered, defer: false)
    window.isRestorable = false
    let view = NSHostingView(rootView: SessionView(link: link))
    window.contentView = view
    window.setFrameOrigin(NSPoint(x: -30000, y: -30000))
    view.layoutSubtreeIfNeeded()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.5))
    guard let surface = link.surface else { preconditionFailure("no surface") }
    nonisolated(unsafe) var got: [(Int32, UInt16)] = []
    Link.sent = { got.append(($0.kind, $0.key)) }
    defer { Link.sent = nil }
    func type(_ code: UInt16, _ text: String) {
      for t in [NSEvent.EventType.keyDown, .keyUp] {
        window.sendEvent(NSEvent.keyEvent(with: t, location: .zero, modifierFlags: [], timestamp: 0,
          windowNumber: window.windowNumber, context: nil, characters: text, charactersIgnoringModifiers: text,
          isARepeat: false, keyCode: code)!)
      }
    }
    let keys: [(UInt16, String, Int32, UInt16)] = [(49, " ", 4, 32), (36, "\r", 4, 13), (48, "\t", 9, 48),
      (123, "\u{F702}", 9, 123), (124, "\u{F703}", 9, 124), (125, "\u{F701}", 9, 125), (126, "\u{F700}", 9, 126)]
    func check(_ when: String) {
      got = []
      for (code, text, _, _) in keys { type(code, text) }
      let want = keys.map { ($0.2, $0.3) }
      precondition(got.count == want.count && zip(got, want).allSatisfy { $0 == $1 }, "\(when): sent \(got), want \(want)")
    }
    precondition(window.makeFirstResponder(surface))
    check("bar closed")
    link.toggleControls.send()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.4))
    link.toggleControls.send()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.4))
    check("after the bar was open")
    window.makeFirstResponder(nil)
    window.makeKeyAndOrderFront(nil)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
    check("window made key again")
    // A host that holds keys: each goes down, and up only when let go.
    link.physicalKeys = true
    func event(_ t: NSEvent.EventType, _ code: UInt16, _ flags: NSEvent.ModifierFlags = [], _ text: String = "") {
      window.sendEvent(NSEvent.keyEvent(with: t, location: .zero, modifierFlags: flags, timestamp: 0,
        windowNumber: window.windowNumber, context: nil, characters: text, charactersIgnoringModifiers: text,
        isARepeat: false, keyCode: code)!)
    }
    func flags(_ code: UInt16, _ f: NSEvent.ModifierFlags, _ raw: UInt) -> NSEvent {
      NSEvent.keyEvent(with: .flagsChanged, location: .zero, modifierFlags: NSEvent.ModifierFlags(rawValue: f.rawValue | raw),
        timestamp: 0, windowNumber: window.windowNumber, context: nil, characters: "", charactersIgnoringModifiers: "",
        isARepeat: false, keyCode: code)!
    }
    got = []
    event(.keyDown, 49, [], " ")
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
    precondition(got.map { $0.0 } == [11], "Space held for 200 ms is down only: \(got)")
    event(.keyUp, 49, [], " ")
    precondition(got.map { $0.0 } == [11, 12] && got.allSatisfy { $0.1 == 49 }, "then up: \(got)")
    // Fast typing: every key down and up in order, Escape too.
    got = []
    for (code, text) in [(53 as UInt16, "\u{1b}"), (0, "a"), (1, "s"), (36, "\r"), (48, "\t"), (123, "\u{F702}")] {
      event(.keyDown, code, [], text); event(.keyUp, code, [], text)
    }
    precondition(got.map { $0.0 } == [11, 12, 11, 12, 11, 12, 11, 12, 11, 12, 11, 12], "fast typing: \(got)")
    precondition(got.map { $0.1 } == [53, 53, 0, 0, 1, 1, 36, 36, 48, 48, 123, 123], "fast typing keys: \(got)")
    // Shift is held as a key; Command only goes down with the next key, so
    // two taps for command mode reach nobody.
    got = []
    surface.flagsChanged(with: flags(56, .shift, 0x2))
    surface.flagsChanged(with: flags(56, [], 0))
    precondition(got.map { $0.0 } == [11, 12] && got.allSatisfy { $0.1 == 56 }, "shift: \(got)")
    got = []
    surface.flagsChanged(with: flags(55, .command, 0x8))
    surface.flagsChanged(with: flags(55, [], 0))
    precondition(got.isEmpty, "a lone Command tap waits for a second one: \(got)")
    // With none, it is the Windows key there (Start), once.
    RunLoop.main.run(until: Date(timeIntervalSinceNow: DoubleTap.window + 0.1))
    if NSApp.isActive {
      precondition(got.map { $0.0 } == [11, 12] && got.allSatisfy { $0.1 == 55 }, "a lone Command tap opens Start: \(got)")
    }
    got = []
    // Command held while clicking or scrolling stays here. The test takes the
    // keyboard itself first: another window in front sends keys up of its own.
    NSApp.activate(ignoringOtherApps: true)
    window.makeKeyAndOrderFront(nil)
    window.makeFirstResponder(surface)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
    surface.flagsChanged(with: flags(55, .command, 0x8))
    surface.scrollWheel(with: NSEvent(cgEvent: CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: 1, wheel2: 0, wheel3: 0)!)!)
    got = []
    surface.flagsChanged(with: flags(55, [], 0))
    RunLoop.main.run(until: Date(timeIntervalSinceNow: DoubleTap.window + 0.1))
    // The harness may let go of every key meanwhile (0xFFFF, as when the
    // window lost the keyboard): that is no key pressed there.
    if NSApp.isActive && window.isKeyWindow {
      precondition(got.allSatisfy { $0 == (12, 0xFFFF) }, "Command and a scroll is no Start: \(got)")
    } else {
      print("Command and a scroll: not judged, the test window lost the focus (\(got))")
    }
    precondition(!link.controlsOpen, "Command, a scroll, then Command is no command mode")
    got = []
    surface.flagsChanged(with: flags(55, .command, 0x8))
    surface.keyDown(with: NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
      windowNumber: window.windowNumber, context: nil, characters: "c", charactersIgnoringModifiers: "c", isARepeat: false, keyCode: 8)!)
    surface.flagsChanged(with: flags(55, [], 0))
    precondition(got.map { $0.0 } == [11, 11, 12, 12] && got.map { $0.1 } == [59, 8, 8, 59], "Command C is Ctrl C on a PC: \(got)")
    commandKeys(link, surface, window, got: { got }, clear: { got = [] })
    // Text a key there can't make goes as text: Caps Lock, Option
    // characters and dead keys, another layout. Option alone stays here.
    got = []
    event(.keyDown, 0, .capsLock, "A"); event(.keyUp, 0, .capsLock, "A")
    precondition(got.map { $0.0 } == [4] && got[0].1 == 65, "Caps Lock A: \(got)")
    got = []
    surface.flagsChanged(with: flags(58, .option, 0x20))
    event(.keyDown, 14, .option, ""); event(.keyUp, 14, .option, "")
    surface.flagsChanged(with: flags(58, [], 0))
    event(.keyDown, 14, [], "é"); event(.keyUp, 14, [], "é")
    precondition(got.map { $0.0 } == [4] && got[0].1 == 0xE9, "dead key then é: \(got)")
    got = []
    surface.flagsChanged(with: flags(58, .option, 0x20))
    event(.keyDown, 27, .option, "–"); event(.keyUp, 27, .option, "–")
    surface.flagsChanged(with: flags(58, [], 0))
    precondition(got.map { $0.0 } == [4] && got[0].1 == 0x2013, "Option dash: \(got)")
    got = []
    event(.keyDown, 16, [], "z"); event(.keyUp, 16, [], "z")
    precondition(got.map { $0.0 } == [4] && got[0].1 == 122, "German Z on the Y key: \(got)")
    // Option and an arrow is Alt and the arrow there.
    got = []
    surface.flagsChanged(with: flags(58, .option, 0x20))
    event(.keyDown, 123, .option, "\u{F702}"); event(.keyUp, 123, .option, "\u{F702}")
    surface.flagsChanged(with: flags(58, [], 0))
    precondition(got.map { $0.0 } == [11, 11, 12, 12] && got.map { $0.1 } == [58, 123, 123, 58], "Option arrow: \(got)")
    // Escape reaches the computer with the mouse locked, as in a game.
    got = []
    surface.locked = true
    event(.keyDown, 53, [], "\u{1b}"); event(.keyUp, 53, [], "\u{1b}")
    precondition(got.map { $0.0 } == [11, 12] && got.allSatisfy { $0.1 == 53 }, "Escape while locked: \(got)")
    // There every key is held, also one that would type something else.
    got = []
    event(.keyDown, 13, .capsLock, "W"); event(.keyUp, 13, .capsLock, "W")
    event(.keyDown, 6, [], "w"); event(.keyUp, 6, [], "w")
    precondition(got.map { $0.0 } == [11, 12, 11, 12] && got.map { $0.1 } == [13, 13, 6, 6], "keys of a game: \(got)")
    surface.locked = false
    // A key down when the window loses focus goes up on the host.
    got = []
    event(.keyDown, 13, [], "w")
    surface.cancelInput()
    precondition(got.map { $0.0 } == [11, 12] && got.last?.1 == 0xFFFF, "focus lost lets go: \(got)")
    // A game takes the mouse: locked by itself, and back with the game's menu, with keys still down.
    var takes: [Bool] = []
    let (take, here) = (Surface.takeMouse, Surface.mouseHere)
    defer { (Surface.takeMouse, Surface.mouseHere) = (take, here) }
    var over = false
    Surface.takeMouse = { takes.append($0); return true }
    Surface.mouseHere = { _ in over }
    got = []
    surface.followGame()
    surface.gameHolds = true
    surface.followGame()
    precondition(takes.isEmpty, "the mouse is elsewhere")
    over = true
    event(.keyDown, 13, [], "w")
    surface.followGame(); surface.followGame()
    precondition(takes == [true] && surface.locked, "locked once: \(takes)")
    surface.gameHolds = false
    surface.followGame()
    precondition(takes == [true, false] && !surface.locked && got.map { $0.0 } == [11], "back, W still down: \(got)")
    event(.keyUp, 13, [], "w")
    // The bar frees it for as long as it is open. Released there, a click takes it again.
    surface.gameHolds = true
    surface.followGame()
    link.controlsOpen = true
    surface.cancelInput(); surface.followGame()
    precondition(!surface.locked && surface.locks, "free while the bar is open")
    surface.lockToggle()
    link.controlsOpen = false
    surface.followGame()
    precondition(!surface.locked && !surface.locks, "released by hand")
    surface.lockToggle(); surface.followGame()
    precondition(surface.locked, "and locked by hand")
    surface.lockToggle()
    surface.mouseDown(with: NSEvent.mouseEvent(with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
      windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!)
    precondition(surface.locked && surface.byGame, "a click takes it again")
    surface.gameHolds = false
    surface.followGame()
    precondition(!surface.locked, "and the game's menu gives it back")
    surface.gameHolds = true
    surface.followGame()
    precondition(surface.locked && surface.byGame, "the next time by itself again")
    // Locked by hand without a game, it stays so.
    surface.gameHolds = false
    surface.followGame()
    surface.lockToggle(); surface.followGame()
    precondition(surface.locked && !surface.byGame, "by hand stays")
    surface.lockToggle()
    link.physicalKeys = false
    window.orderOut(nil)
    print("Space, return, tab and arrows reach the computer; keys are held for as long as here")
  }

  static func promptRetries() {
    let link = Link(), first = Date()
    link.handshake(1, pairing: false)
    let delay = link.refusedForPrompt(at: first)
    let notice = link.permissionNotice(.retrying)
    link.handshake(2, pairing: false)
    let steady = link.active && link.retryAsking && link.linkState == .reconnecting && link.revision == 1
      && link.reconnecting == first && link.permissionNotice(.retrying) == notice
    let next = link.refusedForPrompt(at: first.addingTimeInterval(3))
    guard steady, link.retryAsking, link.reconnecting == first, delay == 2, next == delay else {
      print("Prompt stayed up: \(steady), first refusal kept: \(link.reconnecting == first), pauses: \(delay), \(next)")
      exit(1)
    }
    link.handshake(3, pairing: false)
    link.pictureReady(3)
    precondition(!link.retryAsking && link.reconnecting == nil && link.revision == 3)

    // The test sign-in service answers at once. No session is dialled.
    var pc = Computer(id: "locked-test-prompt", address: "192.168.1.42", name: "Workshop", pinID: "a", lastConnected: Date())
    pc.windows = true
    link.selected = pc
    link.desired = true
    link.waitForPrompt()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    precondition(link.lost && link.away && link.retryAsking && link.connects == 0)
    precondition(link.lostTitle == "Workshop is asking for permission" && link.lostNote.isEmpty && link.lostAction == "Answer here")
    func waitForDial() { RunLoop.main.run(until: Date(timeIntervalSinceNow: 2.2)) }
    waitForDial()
    guard link.connects == 1 else { print("The offer stopped the next dial"); exit(1) }
    link.lostChosen()
    let page = link.lockedScreens
    precondition(page.open && page.prompting && link.desired)
    let connection = page.connection
    link.handshake(4, pairing: false)
    link.waitForPrompt()
    waitForDial()
    precondition(page.open && page.connection === connection && link.connects == 1)
    page.stop()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    precondition(link.away && link.lost && link.connects == 2)
    link.handshake(5, pairing: false)
    link.waitForPrompt()
    link.lostChosen()
    page.letIn()
    page.hears(.prompt)
    page.hears(nil) // Answered at the PC.
    waitForDial()
    precondition(!page.open && link.connects == 3)
    link.lostChosen()
    let fromWait = page.connection
    link.pictureReady(6)
    precondition(page.open && page.fromLost && page.connection === fromWait && link.active && link.desired && !link.retryAsking && !link.lost && !link.away && link.reconnecting == nil)

    link.reportLocked(0)
    page.letIn()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1.2))
    precondition(page.waits && page.connection === fromWait)
    page.hears(.prompt)
    precondition(page.open && page.connection === fromWait)
    page.stop()

    link.reportLocked(2)
    link.showLocked()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    let fromSession = page.connection
    page.letIn()
    page.hears(.prompt)
    link.stop()
    link.waitForPrompt()
    link.handshake(7, pairing: false)
    link.waitForPrompt()
    link.handshake(8, pairing: false)
    link.pictureReady(8)
    link.reportLocked(0)
    precondition(fromSession != nil && page.open && !page.fromLost && page.connection === fromSession)
    link.reportLocked(2)
    link.reportLocked(0)
    precondition(!page.open && page.connection == nil)

    link.reportLocked(2)
    link.showLocked()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    page.refuse()
    precondition(page.refused && page.says == "This Mac is no longer allowed\nOn Workshop, choose “Allow administrator access” under Paired devices.")
    link.showLocked()
    link.waitForPrompt()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    precondition(!page.open && !link.away && link.lostNote == "Someone needs to respond at Workshop.")
    link.handshake(9, pairing: false)
    link.pictureReady(9)
    link.reportLocked(2)
    precondition(page.refused)
    link.reportLocked(0)
    precondition(!page.refused)
    link.waitForPrompt()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    precondition(link.away)
    link.lostChosen()
    page.refuse()
    precondition(!link.away && link.lostAction == "Reconnect")
    pc.pinID = "b"
    link.selected = pc
    precondition(!page.refused)
    link.pictureReady(10)
    print("The same prompt stays through a redial. Refusal removes both offers.")

    pc.id = "locked-test-desk"
    link.selected = pc
    for controls in [false, true] {
      _ = link.refusedForPrompt(at: Date())
      page.show(pc, at: "", prompt: true, fromLost: true)
      page.hears(.prompt)
      let early = page.connection
      if controls { page.hears(nil) }
      link.handshake(11, pairing: false)
      link.pictureReady(11, controls: controls)
      precondition(page.connection === early && page.desk == controls && page.open != controls)
      if controls { page.hears(.prompt) } else { link.stop() }
      link.handshake(12, pairing: false)
      precondition(page.open && !page.desk && page.connection === early)
      page.hears(nil)
      precondition(!page.open && page.connection == nil)
    }
    _ = link.refusedForPrompt(at: Date())
    page.show(pc, at: "", prompt: true, fromLost: true)
    page.hears(.prompt)
    page.hears(nil)
    link.pictureReady(12, controls: false)
    precondition(page.connection == nil)
    link.controlling = true
    link.reportAdmin(true, at: 0)
    link.reportAdmin(true, at: 1)
    link.takeControl()
    page.refuse()
    precondition(link.adminWords.action == nil && link.adminWords.text.contains("Allow administrator access"))
    link.refreshAdmin()
    precondition(link.adminWords.action == nil)
    link.handshake(13, pairing: false)
    precondition(link.adminWords.action == "Take control")
    link.takeControl()
    page.hears(.prompt)
    link.reportLocked(1)
    precondition(page.open && !page.desk)
    page.hears(nil)
    precondition(page.connection == nil)
    pc.id = "locked-test-prompt"
    pc.windows = false
    link.selected = pc
    _ = link.refusedForPrompt(at: Date(timeIntervalSinceNow: -TimeInterval(REDIAL_FOR_MS) / 1000 - 1))
    link.waitForPrompt()
    waitForDial()
    precondition(link.connects == 4 && link.lost && !link.away)
    precondition(link.lostTitle == "Workshop is asking for permission" && link.lostNote == "Someone needs to respond at Workshop.")
    link.handshake(7, pairing: false)
    precondition(link.lost)
    link.waitForPrompt()
    link.suspend()
    waitForDial()
    precondition(link.connects == 4 && link.lost)
    link.resume(wasShowing: false)
    waitForDial()
    precondition(link.connects == 5 && link.lost)
    link.pictureReady(8)
    precondition(!link.lost && !link.retryAsking && link.reconnecting == nil)
    link.disconnect()
  }

  /// What is typed on one PC's page never goes to another: each has its own connection,
  /// and it ends with the session, with another choice and when the PC is forgotten.
  static func lockedPlaces() {
    promptRetries()
    let link = Link(), locked = link.lockedScreens
    func pc(_ id: String, _ pin: String) -> Computer {
      var c = Computer(id: "locked-test-" + id, address: "192.168.1.42", name: id, pinID: pin, lastConnected: Date())
      c.windows = true
      return c
    }
    let admin = Link(), windows = admin.lockedScreens
    admin.selected = pc("desk", "a")
    admin.controlling = true
    admin.reportAdmin(true, at: 0)
    admin.reportAdmin(true, at: 1)
    let title = "A window on desk is running as administrator"
    precondition(admin.adminWords == (title, "Take control"))
    admin.takeControl()
    let shared = windows.connection
    precondition(shared != nil && windows.desk && !windows.open)
    windows.letIn()
    admin.reportAdmin(true, at: CACurrentMediaTime() + 2)
    precondition(admin.adminWords == (title + "\nLaminar can’t control it. Click another window or the taskbar.", nil))
    windows.hears(.prompt)
    precondition(windows.open && windows.connection === shared)
    windows.told(2)
    windows.told(0)
    precondition(windows.open && windows.desk)
    windows.hears(nil)
    precondition(!windows.open && windows.connection === shared)
    windows.hears(.prompt)
    precondition(windows.open && windows.connection === shared)
    windows.hears(nil)
    admin.suspend()
    precondition(!windows.open && windows.connection == nil)
    admin.selected = pc("desk-denied", "b")
    admin.refreshAdmin()
    admin.reportAdmin(true, at: CACurrentMediaTime() + 3)
    precondition(admin.adminWords == ("A window on desk-denied is running as administrator\nThis device can’t control it. Click another window or the taskbar.\nOn desk-denied, choose “Allow administrator access” under Paired devices.", nil))
    admin.selected = pc("older", "c")
    admin.refreshAdmin()
    precondition(admin.adminWords == (admin.adminNotice, nil))

    let (one, two) = (pc("one", "a"), pc("two", "b"))
    link.selected = one
    locked.show(one, at: "")
    let first = locked.connection
    precondition(first != nil && locked.open)
    locked.show(one, at: "")
    precondition(locked.connection === first, "the same PC keeps its connection")
    locked.password = "for one"
    locked.show(two, at: "")
    let second = locked.connection
    precondition(second != nil && second !== first && locked.open && locked.password.isEmpty, "another PC has its own")
    locked.show(pc("two", "c"), at: "")
    precondition(locked.connection !== second, "paired with another PC under the same name")
    link.selected = two
    precondition(locked.connection == nil && !locked.open, "another choice ends it")
    locked.show(two, at: "")
    link.disconnect()
    precondition(locked.connection == nil && !locked.open, "it ends with the session")
    locked.show(two, at: "")
    link.selected = nil
    precondition(locked.connection == nil && !locked.open, "it ends when the PC is forgotten")
    print("Each PC's locked screens have a connection of their own")
    // Windows goes back to its clock when nobody types for a while.
    link.selected = one
    link.macLocked = true
    locked.show(one, at: "", locked: true)
    locked.letIn()
    locked.hears(.lock)
    locked.password = "half"
    locked.hears(nil)
    precondition(locked.open && locked.waits && locked.password == "half", "the page waits for the clock to go")
    locked.hears(.lock)
    precondition(locked.kind == .lock && locked.password == "half", "what was typed is still there")
    locked.hears(nil)
    link.macLocked = false
    link.macLocked = true
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1.3))
    precondition(locked.open && locked.password == "half", "a session that connects again doesn't close it")
    link.macLocked = false
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1.3))
    precondition(!locked.open, "with the desktop back it closes")
    locked.show(one, at: "", locked: false)
    locked.hears(.lock)
    locked.password = "half"
    locked.hears(nil)
    precondition(!locked.open && locked.password.isEmpty, "and so it does when the desktop comes first")
    link.macLocked = true
    locked.show(one, at: "", locked: true)
    locked.hears(.lock)
    locked.password = "half"
    locked.hears(nil)
    locked.hears(.prompt)
    precondition(locked.password.isEmpty, "no other screen gets it")
    locked.late()
    precondition(locked.says == "Nothing was pressed")
    locked.hears(.prompt)
    precondition(locked.says.isEmpty)
    link.disconnect()
    precondition(!locked.open)
    locked.show(one, at: "", locked: true)
    link.macLocked = true
    link.macLocked = false
    precondition(locked.open)
    locked.letIn()
    precondition(!locked.open, "the desktop came back while it asked for a face")
    link.macLocked = true
    locked.show(one, at: "", locked: true)
    locked.letIn()
    locked.hears(.lock)
    locked.password = "half"
    locked.hears(nil)
    link.lost = true
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 5))
    precondition(locked.open && locked.password == "half")
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1.5))
    precondition(!locked.open && locked.password.isEmpty, "with the session lost it doesn't wait for good")
    link.disconnect()
    print("The clock doesn't close a PC's lock screen")

    let off = Computer(id: "off", address: "192.168.1.42", name: "Workshop", pinID: "d", lastConnected: Date())
    precondition(!off.canSignIn)
    var mac = pc("Workshop", "d")
    mac.windows = false
    precondition(mac.canSignIn, "a Linux computer that remote sign-in is on for")
    mac.mac = true
    precondition(mac.canSignIn)
    precondition(LockedAccess.Route.choose(1) == .paired)
    precondition(LockedAccess.Route.choose(-1) == .changed)
    precondition(LockedAccess.Route.choose(-2) == .off)
    func row(_ login: Int32, _ prompts: Int32) -> (String, String?) {
      LockedRow.row(one, login: login, prompts: prompts)
    }
    precondition(row(-1, 1) == ("Off", "one looks like a different computer. Remove it here and pair again."))
    precondition(row(1, 1) == ("On", nil))
    precondition(row(1, -1) == ("On", "Can’t answer permission prompts. Remove one here, pair again, and allow administrator access."))
    for prompts: Int32 in [-3, -2, 0] {
      precondition(row(1, prompts) == ("On", "Can’t answer permission prompts yet. Choose “Allow administrator access” on one."))
    }
    precondition(row(0, -1) == ("Off", "Turn on “Sign in remotely” on one, then connect once."))
    precondition(row(-2, 1) == ("Off", one.loginOff))
    precondition(LockedRow.row(mac, login: 1, prompts: -1) == ("On", nil))
    precondition(LockedRow.row(mac, login: -1, prompts: 0) == ("Off", mac.loginChanged))
    precondition(LockedRow.row(mac, login: 0, prompts: 0) == ("Off", mac.loginOff))
    mac.id = "mac-login-changed"
    link.selected = mac
    link.lost = true
    Task { await link.lookForSignIn() }
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
    precondition(!link.away && link.lostNote == mac.loginChanged)
    mac.id = "mac-login-on"
    link.selected = mac
    (link.active, link.macLocked, link.hostAsks) = (true, true, true)
    precondition(!link.windowsLocked)
    link.showLocked()
    locked.show(mac, at: "", locked: true)
    precondition(!locked.open && locked.connection == nil)
    link.lost = true
    Task { await link.lookForSignIn() }
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
    precondition(link.away && link.lostTitle == "No one is signed in to Workshop")
    precondition(link.lostNote == "Sign in from here to continue." && link.lostAction == "Sign in")
    link.lostChosen()
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.8))
    precondition(locked.connection != nil && !link.away)
    var done = false
    locked.done = { done = true }
    locked.letIn()
    locked.hears(.signIn)
    precondition(locked.open)
    locked.hears(nil)
    precondition(done && !locked.open && locked.connection == nil)
    link.disconnect()
  }

  /// Where the rest of a password goes when the page for it closes meanwhile.
  static func lockedKeys() {
    let link = Link(), locked = link.lockedScreens
    (link.active, link.controlling, link.physicalKeys) = (true, true, true)
    var pc = Computer(id: "locked-test-keys", address: "192.168.1.42", name: "one", pinID: "a", lastConnected: Date())
    pc.windows = true
    link.selected = pc
    let window = KeyWindow(contentRect: NSRect(x: -30000, y: -30000, width: 1280, height: 800),
      styleMask: [.titled, .resizable, .closable, .miniaturizable], backing: .buffered, defer: false)
    window.isRestorable = false
    window.contentView = NSHostingView(rootView: SessionView(link: link))
    window.setFrameOrigin(NSPoint(x: -30000, y: -30000))
    window.makeKeyAndOrderFront(nil)
    func wait(_ s: Double) { RunLoop.main.run(until: Date(timeIntervalSinceNow: s)) }
    wait(0.5)
    nonisolated(unsafe) var got = 0
    Link.sent = { if [4, 9, 11].contains($0.kind) { got += 1 } }
    defer { Link.sent = nil }
    func type(_ letters: String) {
      for c in letters {
        for t in [NSEvent.EventType.keyDown, .keyUp] {
          window.sendEvent(NSEvent.keyEvent(with: t, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
            context: nil, characters: String(c), charactersIgnoringModifiers: String(c), isARepeat: false, keyCode: 0)!)
        }
        // As the keys drawn on a half-open Duo do.
        link.keyLend(4, down: true)
        link.keyLend(4, down: false)
        link.keyHold(97, down: true)
        link.keyHold(97, down: false)
        wait(0.05)
      }
    }
    for (how, end) in [("unlocked there", { link.macLocked = false; locked.hears(nil) }),
      ("sent", { locked.password = "abcd"; locked.sendPassword(); link.macLocked = false; locked.hears(nil) }), ("closed", { locked.stop() }), ("lost", { locked.lose() })] {
      link.macLocked = true
      locked.show(pc, at: "", locked: true)
      precondition(locked.open)
      type("ab")
      precondition(locked.open && got == 0, "\(how): \(got) keys reached the session while the page was opening")
      locked.letIn()
      locked.hears(.lock)
      wait(1.6)
      precondition(locked.open)
      type("cd")
      precondition(locked.open)
      precondition(got == 0, "\(how): \(got) keys reached the session while the page was open")
      end()
      precondition(!locked.open)
      type("efghij")
      precondition(got == 0, "\(how): \(got) keys of the rest reached the session")
      wait(1.5)
      locked.starts()
      type("klm")
      precondition(got == 0, "\(how): \(got) keys of the rest reached the session that came after")
      wait(1.1)
      type("n")
      precondition(got == 3, "\(how): typing goes on after a pause: \(got)")
      got = 0
      locked.stop()
    }
    print("What is typed for a PC's password never reaches the session")
    window.orderOut(nil)
  }

  /// File › Add computer… opens the sheet, and leaves one that is open alone.
  static func addFromMenuBar() {
    let live = Sessions()
    let window = KeyWindow(contentRect: NSRect(x: -30000, y: -30000, width: 860, height: 580),
      styleMask: [.titled, .resizable, .closable, .miniaturizable], backing: .buffered, defer: false)
    window.isRestorable = false
    window.contentView = NSHostingView(rootView: ComputerList(computers: Computers(saved: [], nearby: [], reachable: [:]), sessions: live,
      size: .constant(0), scale: .constant(1)) { _, _, _ in preconditionFailure() })
    window.setFrameOrigin(NSPoint(x: -30000, y: -30000))
    window.makeKeyAndOrderFront(nil)
    func ask() {
      NotificationCenter.default.post(name: ComputerList.addComputer, object: nil)
      RunLoop.main.run(until: Date(timeIntervalSinceNow: 1))
    }
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.5))
    precondition(window.attachedSheet == nil)
    ask()
    let sheet = window.attachedSheet
    precondition(sheet != nil, "Add computer in the menu bar opened nothing")
    ask()
    precondition(window.attachedSheet === sheet, "a second one took the open sheet's place")
    if let sheet { window.endSheet(sheet) }
    window.orderOut(nil)
    print("Add computer in the menu bar opens its sheet, once")
  }

  /// A PC's locked screens, from prompt.png and signin.png in LAMINAR_LOCKED_DIR.
  static func lockedShots(_ dir: String) throws {
    func picture(_ name: String) -> CGImage {
      NSImage(contentsOfFile: "\(dir)/\(name).png")!.cgImage(forProposedRect: nil, context: nil, hints: nil)!
    }
    let (prompt, signin, linux) = (picture("prompt"), picture("signin"), picture("linux"))
    let live = Sessions()
    let link = live.link("locked-test")
    var pc = Computer(id: "locked-test", address: "192.168.1.30", name: "Office PC", pinID: "b", lastConnected: Date())
    pc.windows = true
    link.selected = pc
    precondition(pc.bares("[fe80::1]:49761") == ["fe80::1", "192.168.1.30"] && pc.bares("192.168.1.30:49761") == ["192.168.1.30"])
    let area = promptArea(prompt)
    print("prompt at", area as Any, "of", prompt.width, prompt.height)
    precondition(area != nil && promptArea(signin) == nil)
    let dialog = CGRect(x: 0, y: 0, width: 456, height: 320)
    precondition(promptZoom(dialog, in: CGSize(width: 402, height: 874), whole: 0.2) == 402.0 / 456)
    precondition(promptZoom(dialog, in: CGSize(width: 874, height: 300), whole: 0.2) == 300.0 / 320)
    precondition(promptZoom(dialog, in: CGSize(width: 834, height: 1210), whole: 0.5) * 32 == 44)
    precondition(promptZoom(dialog, in: CGSize(width: 1600, height: 1200), whole: 2) == 2)
    let pixels = CGSize(width: prompt.width, height: prompt.height)
    precondition(promptInset(pixels, area, in: CGSize(width: 960, height: 560), touch: false, clearance: 68) == 0)
    precondition(promptInset(pixels, area, in: CGSize(width: 860, height: 390), touch: true, clearance: 80) == 80)
    let locked = link.lockedScreens
    for right in [false, true] {
      locked.hears(.prompt)
      locked.down(.zero, right: right)
      locked.preview(.prompt, prompt, name: "Office PC")
      precondition(!locked.began(right: right), "too early")
      locked.down(CGPoint(x: -1, y: 0), right: right)
      precondition(!locked.began(right: right), "outside the picture")
      locked.down(.zero, right: right)
      locked.hears(.prompt)
      locked.preview(.prompt, prompt, name: "Office PC")
      precondition(!locked.began(right: right), "the press was on another prompt")
      locked.down(.zero, right: right)
      precondition(!locked.began(right: !right) && locked.began(right: right) && !locked.began(right: right))
    }
    locked.stop()
    for (name, size) in [("", CGSize(width: 960, height: 560)), ("-narrow", CGSize(width: 680, height: 400))] {
      func over(desktop: Bool = false) -> some View {
        ZStack {
          ViewerControls(link: link, menu: link.menu, keyboard: .constant(false), screen: CGRect(origin: .zero, size: size))
          LockedOverlay(link: link, locked: locked)
        }.frame(width: size.width, height: size.height)
          .background {
            if desktop, let desk = NSImage(contentsOfFile: "desk.png") {
              Image(nsImage: desk).resizable().aspectRatio(contentMode: .fill)
            } else {
              Image(decorative: signin, scale: 1).resizable().aspectRatio(contentMode: .fill)
            }
          }.clipped()
      }
      setenv("LAMINAR_FLAT_GLASS", "1", 1)
      link.macLocked = false
      link.reportAdmin(true, at: 0)
      link.reportAdmin(true, at: 0.99)
      precondition(!link.adminFront)
      link.reportAdmin(false, at: 1)
      link.reportAdmin(true, at: 2)
      link.reportAdmin(true, at: 3)
      precondition(link.adminFront)
      try snapshot("stream-admin" + name, over(desktop: true), size: size)
      for what in ["take", "denied", "controlling"] {
        link.selected?.id = "locked-test-desk-" + what
        link.refreshAdmin()
        link.adminFront = what != "controlling"
        link.administrator = link.adminFront ? nil : "Task Manager"
        try snapshot("stream-" + what + name, over(desktop: true), size: size)
      }
      link.administrator = nil
      link.selected = pc
      link.reportAdmin(false, at: 4)
      precondition(!link.adminFront)
      (link.macLocked, link.hostAsks) = (true, true)
      try snapshot("locked-asks" + name, over(), size: size)
      link.selected?.id = "not-let-in"
      try snapshot("locked-asks-there" + name, over(), size: size)
      link.selected = pc
      link.hostAsks = false
      try snapshot("locked-is" + name, over(), size: size)
      locked.says = "Office PC can’t show this screen\nSomeone needs to respond at Office PC."
      try snapshot("locked-says" + name, over(), size: size)
      locked.says = ""
      locked.preview(.prompt, prompt, name: "Office PC")
      try snapshot("locked-prompt" + name, over(), size: size)
      locked.preview(.prompt, prompt, name: "Office PC", ready: false)
      try snapshot("locked-waiting" + name, over(), size: size)
      locked.preview(.prompt, prompt, name: "Office PC", ready: false, again: true)
      try snapshot("locked-again" + name, over(), size: size)
      locked.preview(.lock, signin, name: "Office PC", password: "abcdefghij")
      try snapshot("locked-signin" + name, over(), size: size)
      locked.preview(.keyboard, linux, name: "Office PC")
      try snapshot("locked-linux" + name, over(), size: size)
      locked.stop()
      link.macLocked = false
      link.reconnecting = Date()
      link.retryAsking = true
      try snapshot("locked-retry" + name, over(), size: size)
      link.retryAsking = false
      link.reconnecting = nil
    }
    for each in [ColorScheme.dark, .light] {
      scheme = each
      for state in ["off", "on", "changed"] {
        let mac = Computer(id: "mac-login-" + state, address: "192.168.1.20", name: "Workshop", pinID: "a", mac: true, lastConnected: Date())
        try snapshot(state == "off" ? "locked-mac-page" : "locked-mac-" + state,
          ComputerList(computers: Computers(saved: [mac], nearby: [], reachable: [mac.destination: 1]), sessions: live,
            size: .constant(0), scale: .constant(1), connect: { _, _, _ in }), size: CGSize(width: 860, height: 900))
      }
      for state in ["on", "without-prompts", "off", "changed"] {
        let pc = Computer(id: "locked-" + state, address: "192.168.1.30", name: "Office PC", pinID: "b", windows: true, lastConnected: Date())
        try snapshot(pc.id, ComputerList(computers: Computers(saved: [pc], nearby: [], reachable: [pc.destination: 1]), sessions: live,
          size: .constant(0), scale: .constant(1), connect: { _, _, _ in }), size: CGSize(width: 860, height: 900))
      }
    }
  }

  /// Cursor shapes as hosts send them, through the Mac app's HostCursor, which
  /// writes each into LAMINAR_CURSOR_DUMP (tests/cursor/sheet.py
  /// draws them). FEED is a folder of NAME.json + NAME.bgra (tests/cursor/win-shapes.ps1),
  /// or "mac" for this Mac's system cursors as the Mac host sends them.
  static func cursorFeed(_ feed: String) {
    var shapes: [(String, Sprite, [UInt8])] = []
    if feed == "mac" {
      let names = ["arrow", "hand", "text", "text-vertical", "crosshair", "open-hand", "closed-hand", "not-allowed",
        "copy", "link", "menu", "poof", "resize-left", "resize-right", "resize-left-right", "resize-up", "resize-down", "resize-up-down",
        "zoom-in", "zoom-out", "column", "row"]
      for (i, c) in HostCursor.systems.enumerated() {
        let name = i < names.count ? names[i] : "frame-\(i - names.count)"
        shapes.append((name, Sprite(width: UInt32(c.w), height: UInt32(c.h), hot_x: UInt32(c.hx), hot_y: UInt32(c.hy),
          desktop_w: 1512, desktop_h: 982), c.px))
      }
      // The arrow of another macOS version: no system match, drawn from its pixels.
      if let a = HostCursor.systems.first {
        var px = a.px
        for i in stride(from: 0, to: px.count, by: 4) where px[i + 3] > 0 { px[i + 2] = 255 }
        shapes.append(("arrow-other-version", Sprite(width: UInt32(a.w), height: UInt32(a.h), hot_x: UInt32(a.hx), hot_y: UInt32(a.hy),
          desktop_w: 1512, desktop_h: 982), px))
      }
    } else {
      let files = ((try? FileManager.default.contentsOfDirectory(atPath: feed)) ?? []).filter { $0.hasSuffix(".json") }.sorted()
      for f in files {
        let base = feed + "/" + f.dropLast(5)
        guard let d = FileManager.default.contents(atPath: base + ".json"),
          let j = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
          let px = FileManager.default.contents(atPath: base + ".bgra") else { continue }
        let n = { (k: String) in UInt32((j[k] as? NSNumber)?.intValue ?? 0) }
        if (j["sent"] as? Bool) == false { continue }
        shapes.append((String(f.dropLast(5)), Sprite(width: n("w"), height: n("h"), hot_x: n("hot_x"), hot_y: n("hot_y"),
          desktop_w: n("desktop_w"), desktop_h: 1080), [UInt8](px)))
      }
    }
    // The two clear shapes: hidden (2x2) and held by a game (1x1).
    shapes.append(("hidden-2x2", Sprite(width: 2, height: 2, hot_x: 0, hot_y: 0, desktop_w: 1920, desktop_h: 1080), [UInt8](repeating: 0, count: 16)))
    shapes.append(("held-1x1", Sprite(width: 1, height: 1, hot_x: 0, hot_y: 0, desktop_w: 1920, desktop_h: 1080), [UInt8](repeating: 0, count: 4)))
    let out = ProcessInfo.processInfo.environment["LAMINAR_CURSOR_DUMP"] ?? "cursor-dump"
    var names = ""
    for (i, (name, sprite, px)) in shapes.enumerated() {
      for unit: CGFloat in [1, 0.5] {
        let c = HostCursor()
        precondition(c.update(sprite: sprite, pixels: px, version: i, unit: unit))
        names += "\(name) \(unit) \(c.source)\n"
      }
    }
    try? names.write(toFile: out + "/names.txt", atomically: true, encoding: .utf8)
    print("cursor feed: \(shapes.count) shapes into \(out)")
  }
  static func loginSwitch() throws {
    let fm = FileManager.default
    let dir = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let files = LoginFiles(engine: dir.appendingPathComponent("Host.app"), folder: dir)
    let user = dir.appendingPathComponent("Paired/\(getuid())")
    precondition(!files.on)
    try fm.createDirectory(at: user, withIntermediateDirectories: true)
    defer { try? fm.removeItem(at: dir) }
    precondition(files.on)
    try fm.removeItem(at: user)
    try fm.createSymbolicLink(at: user, withDestinationURL: dir)
    precondition(!files.on)
    try fm.removeItem(at: user)
    try Data().write(to: user)
    precondition(!files.on)

    precondition(files.command(.set(true)) == (files.program, ["allow", "on"]))
    precondition(files.command(.set(false)) == (files.installed, ["allow", "off"]))
    try fm.createDirectory(at: files.program.deletingLastPathComponent(), withIntermediateDirectories: true)
    try Data().write(to: files.program)
    try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: files.program.path)
    precondition(files.command(.set(true)) == (files.program, ["allow", "on"]))
    precondition(files.command(.set(false)) == (files.program, ["allow", "off"]))
    let list = dir.appendingPathComponent("devices.json")
    try Data("[]".utf8).write(to: list)
    precondition(!files.on)
    for contents in ["{", "null", "[{}]", #"[{"id":3,"name":"Mac"}]"#] {
      try Data(contents.utf8).write(to: list)
      precondition(files.on)
    }
    try fm.removeItem(at: list)
    try Data().write(to: dir.appendingPathComponent("allowed.json"))
    precondition(files.on)

    let script = dir.appendingPathComponent("result.sh")
    try Data("echo done\nexit \"$1\"\n".utf8).write(to: script)
    for code: Int32 in [0, 1, 2] {
      let result = LoginFiles.run(URL(fileURLWithPath: "/bin/sh"), [script.path, String(code)])
      precondition(result == (code, "done"))
      let on = LoginAccess.failure(.set(true), code: result.code)
      let off = LoginAccess.failure(.set(false), code: result.code)
      if code == 1 { precondition(!on.isEmpty && !off.isEmpty && on != off) }
      else { precondition(on.isEmpty && off.isEmpty) }
    }
    precondition(!LoginAccess.failure(.set(true), code: nil).isEmpty)
  }

  static func loginShots(_ switches: [String]) throws {
    try loginSwitch()
    let home = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let profile = ShareFiles(environment: ["LAMINAR_SHARE_HOME": home.path])
    var ready = try JSONDecoder().decode(ShareStatus.self,
      from: Data(contentsOf: URL(fileURLWithPath: "core/live/include/share-status.json")))
    (ready.state, ready.viewer, ready.devices[0].live, ready.dictation) = ("ready", nil, false, ShareDictation())
    precondition(ready.login_possible == true)
    // Version 0.15's sharing part doesn't say whether signing in is possible. Not said isn't "can only watch".
    let before = try JSONDecoder().decode(ShareStatus.self, from: Data(#"{"state":"ready"}"#.utf8))
    precondition(before.login_possible == nil)
    for flag in switches {
      let off = flag == "--ui-off-login"
      var status = ready
      if off { status.state = "setup" }
      let model = ShareModel(files: profile, preview: status)
      model.login.example(flag)
      try snapshot("share-" + flag.dropFirst(5), SharePage(share: model), size: CGSize(width: 640, height: off ? 530 : 1160))
    }
  }

  static func main() throws {
    if CommandLine.arguments.contains("--prompt-retries") { return promptRetries() }
    if CommandLine.arguments.contains("--locked-places") { return lockedPlaces() }
    Say.start()
    if sheet { FileManager.default.changeCurrentDirectoryPath(CommandLine.arguments[1] + "/..") } // started as an app
    _ = NSApplication.shared
    NSApp.setActivationPolicy(onscreen || sheet ? .regular : .prohibited)
    // Draw just these without the tests that need a window.
    let login = ["--ui-login-on", "--ui-filevault", "--ui-login-update", "--ui-off-login"]
    let selected = login.filter { CommandLine.arguments.contains($0) }
    if !selected.isEmpty { return try loginShots(selected) }
    UserDefaults.standard.register(defaults: ["hint.controls": true])
    if let dir = ProcessInfo.processInfo.environment["LAMINAR_LOCKED_DIR"] { return try lockedShots(dir) }
    if let feed = ProcessInfo.processInfo.environment["LAMINAR_CURSOR_FEED"] { return cursorFeed(feed) }
    if ProcessInfo.processInfo.environment["LAMINAR_KEYS"] == "1" { return try streamKeysTest() }
    lockedPlaces()
    lockedKeys()
    // Only when asked for, in the virtual Mac: a sheet can come onto the screen.
    if ProcessInfo.processInfo.environment["LAMINAR_ADD_ONLY"] == "1" { return addFromMenuBar() }
    func key(_ code: UInt16, _ flags: NSEvent.ModifierFlags, repeated: Bool = false, _ text: String = "") -> NSEvent {
      NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
        windowNumber: 0, context: nil, characters: text, charactersIgnoringModifiers: text,
        isARepeat: repeated, keyCode: code)!
    }
    // Two quick Command taps toggle command mode; a hold, a slow pair or a
    // key in between never does.
    var tap = DoubleTap()
    precondition(!tap.control(pressed: true, at: 0) && !tap.control(pressed: false, at: 0.1))
    precondition(!tap.control(pressed: true, at: 0.2) && tap.control(pressed: false, at: 0.3))
    precondition(!tap.control(pressed: true, at: 1) && !tap.control(pressed: false, at: 1.5))
    precondition(!tap.control(pressed: true, at: 1.6) && !tap.control(pressed: false, at: 1.7))
    precondition(!tap.control(pressed: true, at: 3) && !tap.control(pressed: false, at: 3.1))
    tap.other()
    precondition(!tap.control(pressed: true, at: 3.2) && !tap.control(pressed: false, at: 3.3))
    precondition(!tap.control(pressed: true, at: 5) && !tap.control(pressed: false, at: 5.1))
    precondition(!tap.control(pressed: true, at: 5.6) && !tap.control(pressed: false, at: 5.65))
    precondition(key(13, .command).localWindowShortcut && key(3, [.control, .command]).localWindowShortcut)
    precondition(key(43, .command).localWindowShortcut && !key(8, .command).localWindowShortcut)
    // One cursor: the drawn one where the computer's is while locked or only
    // watching, this Mac's own in the computer's shape while steering.
    precondition(HostCursor.drawn(locked: false, controlling: false) && !HostCursor.own(locked: false, controlling: false),
      "control off: the computer's pointer is drawn, this Mac's is the plain arrow")
    precondition(!HostCursor.drawn(locked: false, controlling: true) && HostCursor.own(locked: false, controlling: true),
      "steering: this Mac's cursor wears the shape, nothing drawn")
    precondition(HostCursor.drawn(locked: true, controlling: true) && !HostCursor.own(locked: true, controlling: true),
      "locked: drawn only")
    if !sheet {
      try streamKeysTest()
      markTest()
    }
    // Command mode Q ends the session at once.
    let ending = Link()
    ending.active = true
    ending.controlsOpen = true
    Surface(ending).keyDown(with: key(12, [], "q"))
    precondition(!ending.active, "Q must end the session")
    print("Command mode Q ends the session")
    // Command mode D starts dictation only where typing can land.
    let deaf = Link()
    var refusal = ""
    let refused = deaf.dictation.notice.sink { refusal = $0 }
    deaf.controlsOpen = true
    Surface(deaf).keyDown(with: key(2, [], "d"))
    precondition(!deaf.dictation.on && refusal.isEmpty, "D does nothing when the host has no dictation")
    deaf.dictation.offer()
    Surface(deaf).keyDown(with: key(2, [], "d"))
    precondition(!deaf.dictation.on && refusal == T("Can’t dictate to \(deaf.hostName) right now."))
    refused.cancel()
    // Escape ends dictation and stays here, also while it is held. The next one goes to the computer.
    do {
      let speaking = Link()
      speaking.active = true
      speaking.controlling = true
      speaking.dictation.preview("Can you move")
      var got: [Int32] = []
      Link.sent = { got.append($0.kind) }
      let surface = Surface(speaking)
      surface.keyDown(with: key(53, [], "\u{1b}"))
      surface.keyDown(with: NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
        characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: true, keyCode: 53)!)
      precondition(!speaking.dictation.on && got.isEmpty, "Escape ends dictation, and only that: \(got)")
      surface.keyDown(with: key(53, [], "\u{1b}"))
      precondition(!got.isEmpty, "without dictation Escape goes to the computer")
      Link.sent = nil
      print("Escape ends dictation")
    }
    do {
      // Full screen moves the picture to another window. A tick of the clock from
      // before can still come then, and macOS ends the app if that one draws.
      let moved = Link()
      let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 320, height: 200), styleMask: .borderless, backing: .buffered, defer: false)
      window.isReleasedWhenClosed = false
      let surface = Surface(moved)
      window.contentView = surface
      let last = Surface.Upload()
      last.movie = surface.device!.makeTexture(descriptor: .texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 32, height: 20, mipmapped: false))
      last.size = SIMD2(32, 20)
      surface.visible = last
      surface.redraw = true
      precondition(surface.clockLink != nil, "no clock in the new window")
      surface.draw()
      precondition(surface.redraw, "the picture waits for the new clock")
      window.contentView = nil
      print("A late tick after a change of window draws nothing")
    }
    let menu = HostMenu()
    menu.name = "Workshop"
    let data = Data(#"{"cert":[],"key":[],"pin":"demo","secret":[],"id":42,"name":"MacBook Air","others":[{"pin":"test","secret":[],"id":51,"name":"Duo"}]}"#.utf8)
    var settings = Session.credentials(data)!
    menu.viewers = PairedDevice.list(settings)
    precondition(menu.viewers.map(\.name) == ["MacBook Air", "Duo"])
    precondition(live_remove_viewer(&settings, "000000000000002a") == 1)
    precondition(PairedDevice.list(settings).map(\.name) == ["Duo"])
    try snapshot("ready", HostPopover(menu: menu))
    precondition(menu.prompt(1, "04827139", 120) == 0) // a code of this Mac's own shows nowhere
    menu.allow = false
    precondition(!menu.accept(settings, new: ["0000000000000033"]))
    var audio: Bool?
    menu.shareAudio = { audio = $0 }
    menu.audio = false
    precondition(audio == false)
    menu.audio = true
    menu.allow = true
    let before = menu.viewers
    let onList = Session.credentials(data)!
    menu.viewers = [before[0]]
    precondition(menu.accept(onList, new: []) && menu.viewers.map(\.id) == before.map(\.id), "one let in elsewhere shows")
    // One that paired while the last session ran, and isn't the one connecting.
    precondition(menu.accept(onList, new: [before[1].id]) && menu.paired.isEmpty)
    menu.viewers = before
    // New devices that show a code: the card, the wait after wrong ones, and
    // the notice of a device that a paired one let in.
    let asks = #"[{"id":3,"name":"Sam’s Apple TV","address":"192.168.1.77","via":"network","seconds":170,"again":false}]"#
    precondition(menu.prompt(5, asks, 180) == 1 && menu.asks.map(\.id) == [3])
    try snapshot("ask", HostPopover(menu: menu))
    (menu.asks[0].again, menu.wait) = (true, 20)
    try snapshot("ask-again", HostPopover(menu: menu))
    menu.wait = 0
    precondition(menu.prompt(5, "[]", 180) == 1 && menu.asks.isEmpty)
    menu.unsaved = true
    try snapshot("ask-unsaved", HostPopover(menu: menu))
    menu.unsaved = false
    menu.allow = false
    precondition(menu.prompt(5, asks, 180) == 0 && menu.prompt(6, "{}", 0) == 0 && menu.asks.isEmpty)
    menu.allow = true
    menu.letIn = { _ in -1 }
    precondition(menu.prompt(6, "{}", 0) == -1, "a failed save is told")
    menu.news = [LetIn(name: "Sam’s Apple TV", by: "Duo")]
    try snapshot("let-in", HostPopover(menu: menu))
    menu.news = []
    menu.viewers[1].added = ["Sam’s Apple TV"]
    menu.devices = true
    try snapshot("remove-added", HostPopover(menu: menu, removal: menu.viewers[1]))
    menu.devices = false
    menu.viewers = before
    menu.state = .streaming
    menu.stats = "1440p · 60 fps · 3.1 Mb/s"
    try snapshot("watching", HostPopover(menu: menu))
    UserDefaults.standard.register(defaults: [before[1].id: Date().addingTimeInterval(-7200)])
    menu.devices = true
    try snapshot("devices", HostPopover(menu: menu))
    menu.viewers = (1...16).map { PairedDevice(id: String(format: "%016x", $0), name: "Device \($0)") }
    try snapshot("devices-many", HostPopover(menu: menu))
    menu.viewers = before
    try snapshot("remove", HostPopover(menu: menu, removal: before[1]))
    menu.devices = false
    precondition(menu.accept(onList, new: [before[0].id]) && menu.paired == before[0].name)
    try snapshot("paired", HostPopover(menu: menu))
    var fewer = onList
    precondition(live_remove_viewer(&fewer, before[0].id) == 1)
    menu.refuse(fewer)
    precondition(menu.viewers.map(\.id) == PairedDevice.list(fewer).map(\.id) && menu.watching == nil && menu.paired.isEmpty, "one that couldn't be saved is gone again")

    let live = Sessions()
    let link = live.link("mac")
    link.resize(CGSize(width: 3008, height: 1692), 2)
    precondition(link.width <= 3840 && link.width * link.height <= 3840 * 2160)
    let mac = Computer(id: "mac", address: "192.168.1.20", name: "Workshop", pinID: "a",
                       lastConnected: Date().addingTimeInterval(-7200))
    let pc = Computer(id: "pc", address: "192.168.1.42", name: "Office PC", pinID: "b", lastConnected: mac.lastConnected)
    let nearby = Nearby(id: "c", name: "Living room", address: "192.168.1.15:49761")
    let computers = Computers(saved: [mac, pc], nearby: [nearby],
      reachable: [mac.destination: 1, pc.destination: 0, nearby.address: 1])
    computers.probeMS = [mac.destination: 9, nearby.address: 4]
    precondition(computers.availability(pc) == .unreachable && computers.rows.count == 3)
    // Computers nobody checked (no local network yet, or a session elsewhere
    // stopped the checks) say no state, never Connecting.
    let unchecked = Computers(saved: [mac, pc], nearby: [], reachable: [:])
    precondition(unchecked.availability(mac) == .unknown && unchecked.availability(pc) == .unknown && LinkState.unknown.name.isEmpty)
    // Saved computers are checked before the local network question: over
    // Tailscale always, on the home network only once it was asked (no
    // system question by itself).
    for (address, home) in [("100.64.0.23", false), ("office-pc", false), ("office-pc.example.ts.net:49761", false),
                            ("[fd7a:115c:a1e0::1:2]:49761", false), ("192.168.1.20", true), ("10.0.0.4:49761", true),
                            ("172.20.1.1", true), ("studio.local", true), ("studio.local.:49761", true), ("[fe80::1]:49761", true), ("172.32.0.1", false)] {
      precondition(Computers.onHomeNetwork(Computer(id: "t", address: address)) == home, address)
    }
    // Paired over the home network and never scanned: checked, as a session worked.
    let paired = Computer(id: "n", address: "192.168.1.30:49790", lastConnected: Date())
    precondition(Computers.mayCheck(paired, asked: false))
    precondition(!Computers.mayCheck(Computer(id: "h", address: "192.168.1.30"), asked: false))
    precondition(Computers.mayCheck(Computer(id: "h", address: "192.168.1.30"), asked: true))
    precondition(Computers.mayCheck(Computer(id: "t", address: "100.64.0.24:49761"), asked: false))
    func list(_ model: Computers) -> some View {
      ComputerList(computers: model, sessions: live,
                   size: .constant(0), scale: .constant(1)) { _, _, _ in preconditionFailure() }
    }
    if ProcessInfo.processInfo.environment["LAMINAR_SESSION_WINDOW"] == "1" {
      return try sessionWindow(list(computers), mac)
    }
    if ProcessInfo.processInfo.environment["LAMINAR_SESSION_WINDOW"] == "pages" { return try windowShots(computers, live, mac, pc) }
    var windows = pc
    windows.windows = true
    for each in [ColorScheme.dark, .light] {
      scheme = each
      backdrop = AnyView(list(computers).frame(width: 860, height: 580))
      try snapshot("computers", list(computers), size: CGSize(width: 860, height: 580))
      let two = Sessions()
      for (computer, ms) in [(mac, 9.0), (pc, 22.0)] {
        let stream = two.link(computer.id)
        stream.selected = computer
        stream.stats.rtt = ms
        stream.active = true
      }
      try snapshot("two-computers", ComputerList(computers: computers, sessions: two, size: .constant(0), scale: .constant(1),
        connect: { _, _, _ in }, initial: mac.id), size: CGSize(width: 860, height: 580))
      for style in FullScreenStyle.allCases {
        var computer = mac
        computer.defaults.fullScreenStyle = style
        let model = Computers(saved: [computer, pc], nearby: [], reachable: [computer.destination: 1])
        try snapshot("computer-full-screen-\(style.rawValue)", ComputerList(computers: model, sessions: live,
          size: .constant(0), scale: .constant(1), connect: { _, _, _ in }, initial: computer.id),
          size: CGSize(width: 860, height: 740), settle: 0.8)
      }
      try snapshot("empty", list(Computers(saved: [], nearby: [], reachable: [:])), size: CGSize(width: 860, height: 580))
      try snapshot("refused", list(Computers(saved: [], nearby: [], reachable: [:], local: .denied)), size: CGSize(width: 860, height: 580))
      // A new Mac: nothing added, and not shared.
      let nowhere = ShareModel(files: ShareFiles(environment: ["LAMINAR_SHARE_HOME": NSTemporaryDirectory() + "laminar-new-mac"]))
      try snapshot("begin", ComputerList(computers: Computers(saved: [], nearby: [], reachable: [:], local: .notAsked), sessions: live,
                                         size: .constant(0), scale: .constant(1), connect: { _, _, _ in }, share: nowhere), size: CGSize(width: 860, height: 580))
      try snapshot("editor", ComputerEditor(draft: mac, existing: computers.saved, forget: {}) { _ in })
      try snapshot("add", ComputerEditor(draft: Computer(id: "", address: ""), existing: computers.saved) { _ in })
      // The code this Mac shows, its second try, and a phone that adds computers.
      link.shownCode = "4827"
      try snapshot("pair-shown", PairSheet(computer: computers.rows.last!, link: link, address: {}, submit: { _ in },
                                           until: Date().addingTimeInterval(160), codes: 1))
      try snapshot("pair-again", PairSheet(computer: computers.rows.last!, link: link, address: {}, submit: { _ in },
                                           until: Date().addingTimeInterval(178), codes: 2))
      try snapshot("pair-ssh", OverSSHView(code: "4827"))
      link.shownCode = nil
      link.status = T("No one typed the code on the computer in time. Try again.")
      try snapshot("pair-late", PairSheet(computer: computers.rows.last!, link: link, address: {}, submit: { _ in }))
      link.status = ""
      try snapshot("invite", InvitePage(computers: computers, invite: Inviting(squares: .example, until: Date().addingTimeInterval(290))))
      try snapshot("invited", InvitePage(computers: computers, invite: Inviting(squares: Squares(), until: nil,
        added: Admitted(by: "Sam\u{2019}s Duo", names: ["Workshop", "Office PC"], failed: [.init(name: "Living room", why: T("Can’t reach this computer."))]))))
    }
    // This Mac: off, ready, pairing and streaming.
    let shareHome = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-share-shots").path
    let profile = ShareFiles(environment: ["LAMINAR_SHARE_HOME": shareHome])
    precondition(!profile.agent.path.hasPrefix(FileManager.default.homeDirectoryForCurrentUser.path + "/Library"))
    let fixture = try JSONDecoder().decode(ShareStatus.self,
      from: Data(contentsOf: URL(fileURLWithPath: "core/live/include/share-status.json")))
    precondition(fixture.devices.count == 2 && fixture.steps.last?.id == "mic")
    precondition(fixture.page?.url.isEmpty == false && fixture.page?.note == "")
    var waiting = fixture
    waiting.viewer = nil
    waiting.state = "ready"
    waiting.devices[0].live = false
    waiting.devices[0].last_seen = UInt64(Date().addingTimeInterval(-300).timeIntervalSince1970)
    waiting.devices[1].last_seen = UInt64(Date().addingTimeInterval(-86400).timeIntervalSince1970)
    (waiting.dictation.state, waiting.dictation.have) = ("off", 0)
    var alone = waiting  // nobody can reach this Mac yet
    (alone.addresses, alone.waiting) = ([], "tailscale")
    var away = waiting  // reachable, but not at the address it kept
    away.waiting = "address"
    let kept = ShareModel(files: profile, preview: away)
    kept.settings.bind = "192.168.1.20:49761"
    try snapshot("share-moved", SharePage(share: kept), size: CGSize(width: 640, height: 1100))
    kept.settings.choose(lan: true, moved: false)
    precondition(kept.settings.arguments.contains("192.168.1.20:49761") && kept.settings.lan)
    kept.settings.choose(lan: true, moved: true)
    precondition(kept.settings.arguments.contains("auto:49761"))
    var first = waiting
    first.devices = []
    let streaming = fixture
    var asked = waiting
    asked.requests = [AskRequest(id: 3, name: "Sam’s Apple TV", address: "192.168.1.77", via: "network", seconds: 170)]
    var news = waiting
    news.news = [LetIn(name: "Sam’s Apple TV", by: "Sam’s iPhone")]
    var unsaved = waiting
    unsaved.tried_unsaved = true
    for (name, status) in [("share-off", nil), ("share-first", first), ("share-ready", waiting), ("share-ask", asked), ("share-news", news), ("share-unsaved", unsaved), ("share-alone", alone), ("share-streaming", streaming)] as [(String, ShareStatus?)] {
      let model = ShareModel(files: profile, preview: status)
      let view = ComputerList(computers: computers, sessions: live, size: .constant(0),
                              scale: .constant(1), connect: { _, _, _ in preconditionFailure() },
                              share: model, initial: ComputerList.thisMac)
      for each in [ColorScheme.dark, .light] {
        scheme = each
        try snapshot(name, view, size: CGSize(width: 860, height: name == "share-ready" ? 1160 : 640))
      }
    }
    try snapshot("share-trying", SharePage(share: ShareModel(files: profile, quiet: .trying)), size: CGSize(width: 640, height: 420))
    // The whole page with the other addresses open.
    let tall = ShareModel(files: profile, preview: waiting)
    scheme = .light
    try loginShots(login)
    tall.settings.page = true
    try snapshot("share-more", SharePage(share: tall, more: true), size: CGSize(width: 640, height: 940))
    // Apple renamed the permission to control a Mac twice.
    let named = { (a: Int, b: Int) in ControlAccess.name(OperatingSystemVersion(majorVersion: a, minorVersion: b, patchVersion: 0)) }
    precondition(named(15, 7) == T("Accessibility") && named(26, 6) == T("Accessibility"))
    precondition(named(27, 0) == T("Device Control and Data Access") && named(27, 2) == named(27, 0))
    precondition(named(27, 3) == T("System & App Protection Override") && named(28, 0) == named(27, 3))
    var viewOnly = waiting
    viewOnly.login_possible = false
    (viewOnly.steps[1].done, viewOnly.steps[1].optional) = (false, true) // As the host says it (ShareEngine).
    let noControl = ShareModel(files: profile, preview: viewOnly)
    precondition(noControl.summary == T("Sharing") && noControl.missing.map(\.id) == ["control"])
    try snapshot("share-control", SharePage(share: noControl), size: CGSize(width: 640, height: 860))
    var fresh = viewOnly
    fresh.steps[0].done = false
    fresh.devices = []
    let needs = ShareModel(files: profile, preview: fresh)
    precondition(needs.summary == T("Needs attention") && needs.missing.map(\.id) == ["screen", "control"])
    try snapshot("share-needs", SharePage(share: needs), size: CGSize(width: 640, height: 900))
    // The engine restarts, as after macOS allowed the screen: the page stays, without the viewer.
    var inSession = fresh
    (inSession.viewer, inSession.controlling, inSession.devices) = ("Phone", true, waiting.devices)
    let restarting = ShareModel(files: profile, preview: inSession, quiet: .starting)
    restarting.hangup()
    precondition(restarting.on && !restarting.sharing && restarting.line == T("Starting…") && restarting.summary == T("Starting…"))
    precondition(restarting.shown?.devices == waiting.devices && restarting.shown?.viewer == nil && restarting.missing.count == 2)
    try snapshot("share-restarting", SharePage(share: restarting), size: CGSize(width: 640, height: 900))
    let gone = ShareModel(files: profile, preview: inSession, quiet: .trying)
    gone.hangup()
    precondition(gone.shown == nil && gone.line == T("Not running yet. macOS will keep trying."))
    try sessionShots(link)
    for state in ["downloading", "ready", "failed"] {
      var s = waiting
      s.dictation = fixture.dictation
      s.dictation.state = state
      if state == "ready" { s.dictation.have = s.dictation.total }
      if state == "failed" { s.dictation.why = "Connection lost." }
      try snapshot("share-dictation-\(state)", SharePage(share: ShareModel(files: profile, preview: s)), size: CGSize(width: 640, height: 780))
    }
    scheme = .dark
    // Never shared: the switch waits for macOS to allow both, then works.
    let new = ShareModel(files: profile)
    precondition(!new.everShared && new.needed.map(\.id) == ["screen", "control"] && !new.on)
    new.turnOn()
    precondition(!new.on && !FileManager.default.fileExists(atPath: profile.agent.path))
    var half = ShareStatus()
    (half.state, half.steps) = ("setup", Array(viewOnly.steps.prefix(2)))
    let halfway = ShareModel(files: profile, preview: half)
    precondition(!halfway.sharing && halfway.needed.map(\.id) == ["control"])
    try snapshot("share-setup-half", SharePage(share: halfway), size: CGSize(width: 640, height: 460))
    halfway.guide.begin("control")
    try snapshot("share-setup-guided", SharePage(share: halfway), size: CGSize(width: 640, height: 460))
    firstSize()
    try guideShots()
    half.steps[1].done = true
    let allowed = ShareModel(files: profile, preview: half)
    precondition(!allowed.sharing && allowed.needed.isEmpty)
    let rows = List {
      ForEach(Array(([nil, waiting, streaming] as [ShareStatus?]).enumerated()), id: \.offset) { _, status in
        ThisMacRow(share: ShareModel(files: profile, preview: status))
      }
    }.listStyle(.sidebar).frame(width: 240, height: 170)
    try snapshot("share-rows", rows)
    // Swift's commands reach the Rust engine end, and its status comes back.
    let socket = "/tmp/lsh-ui-\(getpid())/s"
    // Callbacks arrive on the link's own threads.
    final class Box: @unchecked Sendable {
      private let lock = NSLock()
      private var all: [String] = []
      func append(_ line: String) { lock.withLock { all.append(line) } }
      var lines: [String] { lock.withLock { all } }
    }
    let box = Box()
    let context = Unmanaged.passUnretained(box).toOpaque()
    let server = live_share_serve(socket, context) { context, text in
      Unmanaged<Box>.fromOpaque(context!).takeUnretainedValue().append(String(cString: text!))
    }!
    let fixtureText = try String(contentsOfFile: "core/live/include/share-status.json", encoding: .utf8)
    precondition(live_share_publish(server, fixtureText.replacingOccurrences(of: "\n", with: "")) == 1)
    let client = live_share_dial(socket, context) { context, text in
      if let text { Unmanaged<Box>.fromOpaque(context!).takeUnretainedValue().append(String(cString: text)) }
    }!
    precondition(live_share_send(client, #"{"cmd":"remove","id":"0000000000000033"}"#) == 1)
    // Wait for both directions, not for a fixed time: a busy machine is slower.
    let removed = { box.lines.contains(#"{"cmd":"remove","id":"0000000000000033"}"#) }
    let status = { box.lines.contains { (try? JSONDecoder().decode(ShareStatus.self, from: Data($0.utf8))) == fixture } }
    let deadline = Date(timeIntervalSinceNow: 10)
    while !(removed() && status()) && Date() < deadline { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02)) }
    precondition(removed(), "\(box.lines)")
    precondition(status(), "\(box.lines)")
    live_share_hangup(client)
    live_share_stop(server)
    print("Share link: Swift and Rust agree")
    if !sheet { try shareMoveTest() }
    var once = windows.defaults
    precondition(once == ConnectionChoice(shown: .init(screen: .viewerOnly), mute: true) && once.screen.rawValue == live_default_screen())
    once.screen = .host
    once.mute = false
    precondition(windows.defaults == mac.defaults)
    let handle = live_new(0)!
    defer { live_free(handle) }
    var offer = LiveSettings()
    once.apply(to: handle, settings: &offer)
    precondition(offer.pc_screen == 1 && live_speakers(handle, -1) == 1)
    windows.defaults.apply(to: handle, settings: &offer)
    precondition(offer.pc_screen == 2 && live_speakers(handle, -1) == 0)
    windows.defaults = ConnectionChoice(shown: .init(screen: .viewerOnly), mute: false)
    windows.defaults.fullScreenStyle = .macOS
    windows.defaults.apply(to: handle, settings: &offer)
    precondition(offer.pc_screen == 2 && live_speakers(handle, -1) == 1)
    let encoded = try JSONEncoder().encode([mac, windows])
    let decoded = try JSONDecoder().decode([Computer].self, from: encoded)
    precondition(decoded.map(\.windows) == [nil, true])
    precondition(decoded[0].fullScreenStyle == nil && decoded[0].defaults.fullScreenStyle == .borderless)
    precondition(decoded[1].defaults.fullScreenStyle == .macOS)
    // A computer that offered only its own screen is still asked for the default,
    // so the first connection after its update gets it, and changing another
    // default doesn't save its own screen. One that says nothing offers all three.
    var single = mac
    (single.pcScreen, single.onlyPhone, single.separateScreen) = (nil, nil, nil)
    single.screens = 2
    precondition(single.offered == [.host], "\(single.offered)")
    precondition(single.defaults.screen == .viewerOnly, "\(single.defaults.screen)")
    var capped = single
    capped.defaults.limit = 20
    precondition(capped.pcScreen == false, "a screen nobody chose was saved")
    single.screens = 3
    precondition(single.offered == [.separate, .host] && single.defaults.screen == .separate)
    precondition(mac.offered.count == 3)
    // Several monitors are choices of their own. One that is gone gives way to
    // the main one, and is back with the monitor.
    var desk = mac
    desk.monitors = [.init(id: "a", name: "Dell"), .init(id: "b", name: "ASUS")]
    precondition(desk.screenChoices("PC").map(\.name) == [T("Exclusive display"), T("Extended display"), "Dell", "ASUS"])
    desk.defaults.shown = desk.choices[3]
    precondition(desk.defaults.screen == .host && desk.defaults.shown.monitor == "b")
    desk.monitors = [.init(id: "a", name: "Dell")]
    precondition(desk.defaults.shown == .init(screen: .host) && desk.choices.count == 3)
    // A launcher that is no longer there gives way to the desktop.
    single.launchers = [["steam", "Steam Big Picture"]]
    single.startIn = "steam"
    precondition(single.defaults.startIn == "steam" && mac.defaults.startIn.isEmpty)
    single.launchers = []
    precondition(single.defaults.startIn.isEmpty)
    precondition(decoded.map(\.defaults) == [ConnectionChoice(), windows.defaults])
    let legacy = Data(#"{"id":"pc","address":"pc","name":"","nickname":"","route":"","stun":"","rendezvous":"","windows":true,"pcScreen":true}"#.utf8)
    let old = try JSONDecoder().decode(Computer.self, from: legacy)
    precondition(old.defaults == ConnectionChoice(shown: .init(screen: .host), mute: true))
    let met = Computer.kept(Data(#"[{"id":"pc","address":"192.168.1.20:49790","name":"","nickname":"","route":"","stun":"192.0.2.1:3478","rendezvous":"192.0.2.1:7000"},{"id":"mac","address":"mac","name":"","nickname":"","route":"","stun":"","rendezvous":""}]"#.utf8))!
    precondition(Computer.kept(Data(#"[{"id":"pc""#.utf8)) == nil && Computer.kept(Data("[]".utf8))?.isEmpty == true)
    let store = UserDefaults(suiteName: "laminar.test.aside")!
    store.removePersistentDomain(forName: "laminar.test.aside")
    for each in ["[{", "[{", "{}"] { Computers.putAside(Data(each.utf8), in: store) }
    precondition(store.data(forKey: "computers.bad") == Data("[{".utf8) && store.data(forKey: "computers.bad1") == Data("{}".utf8))
    precondition(store.data(forKey: "computers.bad2") == nil)
    store.removePersistentDomain(forName: "laminar.test.aside")
    precondition(met.map(\.id) == ["pc", "mac"] && met.allSatisfy { $0.stun.isEmpty && $0.rendezvous.isEmpty })
    precondition(met[0].destination == "192.168.1.20:49790")
    // A separate display saved before separateScreen was the old default and
    // moves to the new one; one picked from now on stays.
    let unchosen = Data(#"{"id":"pc","address":"pc","name":"","nickname":"","route":"","stun":"","rendezvous":"","pcScreen":false,"onlyPhone":false,"muteSpeakers":false}"#.utf8)
    let moved = try JSONDecoder().decode(Computer.self, from: unchosen)
    precondition(moved.defaults == ConnectionChoice(shown: .init(screen: .viewerOnly), mute: false))
    var chosen = windows
    chosen.defaults = ConnectionChoice(shown: .init(screen: .separate))
    let again = try JSONDecoder().decode(Computer.self, from: JSONEncoder().encode(chosen))
    precondition(again.defaults.screen == .separate && again.separateScreen == true)
    let computer = computers.rows.last!
    link.active = true
    try snapshot("connected", PairSheet(computer: computer, link: link, address: {}, submit: { _ in }))
    link.active = false
    link.status = Link.unreached
    try snapshot("retry", PairSheet(computer: computer, link: link, address: {}, submit: { _ in }))

    link.status = ""
    try windowShots(computers, live, mac, pc)
    if sheet {
      link.selected = mac
      func window(_ name: String, _ view: some View) throws { try snapshot(name, view, size: CGSize(width: 860, height: 580), settle: 0.8) }
      link.status = T("Connecting…")
      try window("connecting", list(computers))
      link.status = ""
      link.waking = Date()
      try window("waking", list(computers))
      link.waking = nil
      link.busyElsewhere = true
      try window("busy", list(computers))
      link.busyElsewhere = false
      link.status = Link.unreached
      try window("failed", list(computers))
      link.status = ""
      link.active = true
      try window("streaming", list(computers))
      link.active = false
      try window("forget", ComputerList(computers: computers, sessions: live, size: .constant(0), scale: .constant(1), connect: { _, _, _ in }, removal: mac))
      try snapshot("invite-phone", InvitePage(computers: computers, invite: Inviting(squares: .example, until: Date().addingTimeInterval(230), phone: "Sam\u{2019}s iPhone")))
      try snapshot("invite-over", InvitePage(computers: computers, invite: Inviting(squares: .example, until: nil, over: true)))
    }
    // The computer forgot this device: the list offers Pair Again; pressing
    // it opens pairing for that computer and leaves the saved one as it was.
    link.selected = mac
    link.forgotten = true
    link.endedWhy = 3
    precondition(link.lostAction == T("Pair again"))
    for each in [ColorScheme.dark, .light] {
      scheme = each
      backdrop = AnyView(list(computers).frame(width: 860, height: 580))
      try snapshot("forgotten", list(computers), size: CGSize(width: 860, height: 580))
    }
    scheme = .dark
    // Sorted: a dictionary inside encodes in any order.
    let encoder = JSONEncoder()
    encoder.outputFormatting = .sortedKeys
    let savedBefore = try encoder.encode(computers.saved)
    link.lostChosen()
    precondition(link.pairRequest?.id == mac.id, "Pair Again must open pairing for this computer")
    precondition(!link.forgotten && link.endedWhy == 0)
    let savedAfter = try encoder.encode(computers.saved)
    precondition(savedAfter == savedBefore, "the saved computer must stay")
    link.pairRequest = nil
    // A typed code pairs anew with an empty vault in memory; when it fails,
    // the saved pairing is back exactly as it was.
    let probe = Session(host: false, account: "ui-test-\(UUID().uuidString)")
    probe.settings.length = 5
    withUnsafeMutablePointer(to: &probe.settings) { live_credentials($0).update(repeating: 7, count: 5) }
    precondition(!probe.connect("127.0.0.1:9", code: "04827139", stun: ""))
    precondition(probe.settings.length == 5, "a failed pairing must keep the saved one")
    link.selected = mac
    link.active = true
    link.controlling = true
    link.streamHeight = 1440
    link.gameHz = 60
    link.stats = Link.Stats(rtt: 9, loss: 0, kbps: 3100, fps: 60, path: "Direct")
    link.dictation.previewReady()
    link.audio.previewReady()
    let size = CGSize(width: 960, height: 560)
    func overlay() -> some View {
      ViewerControls(link: link, menu: link.menu, keyboard: .constant(false), screen: CGRect(origin: .zero, size: size))
        .frame(width: size.width, height: size.height)
        .background {
          if let picture = NSImage(contentsOfFile: "/System/Library/Desktop Pictures/.thumbnails/Big Sur Coastline.heic") {
            Image(nsImage: picture).resizable().aspectRatio(contentMode: .fill)
          } else { Color.raised }
        }.clipped()
    }
    // More's rows and header are the ones every viewer has, in icons.json's
    // order (PanelItem), on the Mac and the phones alike.
    precondition(Say.own != nil || PanelItem.detail(rtt: PanelItem.sample.rtt, fps: PanelItem.sample.fps, mbps: PanelItem.sample.mbps) == PanelItem.sample.text)
    precondition(Say.own != nil || PanelItem.detail(rtt: 0, fps: 0, mbps: 0) == PanelItem.sample.unknown)
    precondition(PanelItem.mac(screens: 3, toMac: false) == PanelItem.allCases.filter { $0.on.contains("mac") }, "the Mac's More drifted")
    precondition(PanelItem.mac(screens: 3, toMac: true) == PanelItem.mac(screens: 3, toMac: false).filter { $0 != .commandCtrl }, "Command is Ctrl only on a PC")
    precondition(PanelItem.phone(keys: true, zoomed: true, here: true, screens: 3, copies: true, newer: true, command: true) == PanelItem.allCases.filter { $0.on.contains("iphone") }, "the phone's More drifted")
    // Full screen chosen while a reconnect was under way survives it:
    // entering full screen resizes, and a resize reconnects.
    do {
      var then = Computer(id: "mac", address: "192.168.1.20")
      then.fullScreen = nil
      var now = then
      now.fullScreen = true
      precondition(Link.latest(now, then)?.fullScreen == true, "full screen lost by a reconnect")
      precondition(Link.latest(nil, then)?.id == then.id)
    }
    precondition(link.linkState == .streaming)
    try snapshot("puck", overlay(), size: size)
    setenv("LAMINAR_FLAT_GLASS", "1", 1)
    link.menu.close()
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
    try snapshot("stream", overlay(), size: size, settle: 0.6)
    link.toggleControls.send()
    // A spot lit, as the mouse or the arrows do it.
    setenv("LAMINAR_UI_LIT", "2", 1)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
    try snapshot("menu-lit", overlay(), size: size, settle: 0.6)
    precondition(link.controlsOpen && link.menu.ring.lit == 2, "the menu is open with Search lit")
    link.toggleControls.send()
    unsetenv("LAMINAR_UI_LIT"); unsetenv("LAMINAR_FLAT_GLASS")
    // More, its glass drawn flat: the shape.
    for each in [ColorScheme.light, .dark] {
      scheme = each
      setenv("LAMINAR_UI_MORE", "1", 1); setenv("LAMINAR_FLAT_GLASS", "1", 1)
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
      try snapshot("more-right", overlay(), size: size, settle: 0.6)
      link.toggleControls.send()
      unsetenv("LAMINAR_UI_MORE"); unsetenv("LAMINAR_FLAT_GLASS")
    }
    // The widest numbers beside a long name: the numbers are never cut.
    do {
      let (kept, stats) = (link.selected, link.stats)
      link.selected = Computer(id: "wide", address: "127.0.0.1:52817", name: "127.0.0.1:52817 office-workstation")
      link.stats = Link.Stats(rtt: 125, loss: 0, kbps: 100_000, fps: 120, path: "Direct")
      setenv("LAMINAR_UI_MORE", "1", 1); setenv("LAMINAR_FLAT_GLASS", "1", 1)
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
      try snapshot("more-widest", overlay(), size: size, settle: 0.6)
      link.toggleControls.send()
      unsetenv("LAMINAR_UI_MORE"); unsetenv("LAMINAR_FLAT_GLASS")
      (link.selected, link.stats) = (kept, stats)
    }
    // A shortcut of your own: one icon on the bar before the logo; it
    // presses its keys in turn and lets go in reverse; the bar is remembered.
    do {
      let bar = OwnBar("menu-test")
      link.own = bar
      bar.reset()
      bar.add(Shortcut(name: "Speaker", keys: [227, 44], icon: "voice"))
      bar.add(Shortcut(name: "Screenshot", keys: [225, 227, 33], icon: "camera"), show: false)
      let sky = bar.shortcuts[0].id, shot = bar.shortcuts[1].id
      precondition(OwnBar.first == ["lockMouse", "fullScreen", "windows", "dictate", "search", "laminar"], "first: \(OwnBar.first)")
      precondition(bar.shown == ["lockMouse", "fullScreen", "windows", "dictate", "search", sky, "laminar"], "a new shortcut goes before Laminar")
      precondition(bar.tray.contains(shot) && !bar.tray.contains("laminar"))
      precondition(OwnBar("menu-test").shortcuts.map(\.name) == ["Speaker", "Screenshot"], "shortcuts are remembered")
      bar.place(shot, before: sky)
      precondition(OwnBar("menu-test").shown == ["lockMouse", "fullScreen", "windows", "dictate", "search", shot, sky, "laminar"] && bar.full, "placed: \(bar.shown)")
      bar.place("escape", before: nil)
      precondition(!bar.shown.contains("escape"), "a full menu takes no more")
      bar.nudge(shot, by: -1)
      precondition(bar.shown[4] == shot, "nudged: \(bar.shown)")
      bar.takeOff("dictate")
      bar.takeOff("laminar")
      precondition(!OwnBar("menu-test").shown.contains("dictate") && bar.tray.contains("dictate") && bar.shown.contains("laminar"), "taken off, Laminar stays")
      // The shortcuts that stood on the bar come along to the menu.
      UserDefaults.standard.removeObject(forKey: "ring.spots.menu-test")
      UserDefaults.standard.removeObject(forKey: "ring.spots")
      let old = try! JSONSerialization.jsonObject(with: JSONEncoder().encode(bar.shortcuts[0]))
      UserDefaults.standard.set(try! JSONSerialization.data(withJSONObject: ["shown": ["dictate", sky], "shortcuts": [old]]), forKey: "bar.shortcuts")
      precondition(OwnBar("menu-test").shown == ["lockMouse", "fullScreen", "windows", "dictate", "search", sky, "laminar"], "from the bar: \(OwnBar("menu-test").shown)")
      // The menu is the computer's: none of it on a PC, no search or windows
      // where there are no keys for them, nor in Steam until they are added.
      precondition(OwnBar("menu-pc", mac: false, windows: true).shown == OwnBar.first, "a PC starts anew")
      precondition(OwnBar("menu-linux", mac: false).shown == ["lockMouse", "fullScreen", "dictate", "laminar"], "Linux: \(OwnBar("menu-linux", mac: false).shown)")
      let steam = OwnBar("menu-test", steam: true)
      precondition(steam.shown == ["lockMouse", "fullScreen", "dictate", "laminar"] && steam.tray.contains("search"), "Steam: \(steam.shown)")
      precondition(keyed("Full screen", "F") == "Full screen (F)" && keyed("Edit quick menu", "") == "Edit quick menu")
      UserDefaults.standard.removeObject(forKey: "bar.shortcuts")
      bar.save()
      precondition(Shortcut.spell([225, 227, 33]) == "⇧⌘ 4" && Shortcut.spell([227, 44], pc: true) == "\(T("Win"))+\(T("Space"))")
      var got: [(Int32, UInt16)] = []
      Link.sent = { got.append(($0.kind, $0.key)) }
      link.combo([227, 44])
      Link.sent = nil
      precondition(got.map { $0.0 } == [11, 11, 12, 12] && got.map { $0.1 } == [227, 44, 44, 227], "combo: \(got)")
      bar.reset()
      bar.add(Shortcut(name: "Speaker", keys: [227, 44], icon: "voice"))
      bar.add(Shortcut(name: "Spotlight", keys: [227, 44], icon: "search"), show: false)
      bar.add(Shortcut(name: "Screenshot", keys: [225, 227, 33], icon: "camera"), show: false)
      setenv("LAMINAR_FLAT_GLASS", "1", 1)
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
      try snapshot("bar-own", overlay(), size: size, settle: 0.6)
      link.toggleControls.send()
      unsetenv("LAMINAR_FLAT_GLASS")
      try snapshot("edit-bar", EditBar(bar, windows: false), size: CGSize(width: 680, height: 760))
      try snapshot("edit-bar-picked", EditBar(bar, windows: false, picked: bar.shortcuts[0].id), size: CGSize(width: 680, height: 760))
      try snapshot("edit-bar-low", EditBar(bar, windows: false, picked: bar.shortcuts[0].id, room: 500), size: CGSize(width: 680, height: 500))
      try snapshot("edit-shortcut", ShortcutForm(shortcut: .constant(bar.shortcuts[0]), windows: false, delete: {})
        .padding(14).frame(width: 380, height: 360).background(Color.raised).foregroundStyle(Color.mist), size: CGSize(width: 380, height: 360))
      bar.reset()
      print("Shortcuts: bar, tray, order, combo, memory")
    }
    // The microphone switched on: waiting for an app there, then open for one.
    link.audio.mic = true
    // More shows its switch (greyed without one); the logo has a coral dot while
    // an app there has the microphone; a computer without one says so.
    for (name, use, ready) in [("mic-waiting", 0, true), ("mic-live", 1, true), ("mic-none", -1, false)] {
      link.audio.previewReady(Int32(use), ready: ready)
      if !ready { link.audio.mic = false }
      setenv("LAMINAR_FLAT_GLASS", "1", 1)
      precondition(link.audio.live == (use == 1))
      try snapshot(name + "-closed", overlay(), size: size)
      setenv("LAMINAR_UI_MORE", "1", 1)
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
      try snapshot(name, overlay(), size: size, settle: 0.6)
      link.toggleControls.send()
      unsetenv("LAMINAR_FLAT_GLASS"); unsetenv("LAMINAR_UI_MORE")
    }
    link.audio.mic = false
    link.audio.previewReady()
    // While the host loads the recognizer, then with words still being heard; the source is silent and local.
    link.dictation.previewLoading()
    try snapshot("dictation-loading", overlay(), size: size)
    link.dictation.preview("Can you move the meeting to Thursday at 3 PM")
    try snapshot("dictation", overlay(), size: size)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
    try snapshot("dictating", overlay(), size: size, settle: 0.6)
    link.toggleControls.send()
    link.macLocked = true
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
    link.macLocked = false
    link.dictation.stop()
    link.copying = "Copying from Workshop: 10%, 3 min left, slower to keep the video smooth"
    try snapshot("copying", overlay(), size: size)
    link.copying = ""
    try snapshot("stats", StatsSheet(link: link))
    link.reconnecting = Date().addingTimeInterval(-3)
    precondition(link.linkState == .reconnecting)
    try snapshot("reconnecting", overlay(), size: size)
    link.lost = true
    precondition(link.linkState == .lost)
    // On the Mac, Lost is a window-modal alert. AppKit moves a window on screen
    // to present a sheet, so this one can only be taken with LAMINAR_ONSCREEN=1.
    if onscreen || sheet { try snapshot("lost", overlay(), size: size) }
    else { print("lost: alert sheet, on screen only (LAMINAR_ONSCREEN=1)") }
    guard sheet else { return }
    for (name, why) in [("lost-away", { link.signedOut = true }), ("lost-mac-away", { link.selected?.mac = true; link.signedOut = true }), ("lost-taken", { link.takenOver = true }), ("lost-ended", { link.endedWhy = 2 }), ("lost-removed", { (link.endedWhy, link.forgotten) = (3, true) }),
                        ("lost-busy", { link.busyElsewhere = true }), ("lost-busy-old", { (link.busyElsewhere, link.mustPair) = (true, true) })] as [(String, () -> Void)] {
      (link.takenOver, link.endedWhy, link.busyElsewhere, link.mustPair, link.forgotten) = (false, 0, false, false, false)
      link.signedOut = false
      why()
      try snapshot(name, overlay(), size: size)
      link.selected = mac
    }
    (link.busyElsewhere, link.mustPair, link.lost, link.reconnecting) = (false, false, false, nil)
    // The mark by how the link does, in the bar's corner and in the open bar.
    let well = link.stats
    for (name, rtt, health) in [("slow", 140.0, UInt8(1)), ("bad", 420.0, 0)] {
      // Said again and again, as a link does.
      let again = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in
        MainActor.assumeIsolated { (link.stats.rtt, link.stats.health) = (rtt, health) }
      }
      defer { again.invalidate() }
      try snapshot(name + "-closed", overlay(), size: size, settle: 4)
      setenv("LAMINAR_UI_MORE", "1", 1)
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { link.toggleControls.send() }
      try snapshot(name, overlay(), size: size, settle: 4)
      link.toggleControls.send()
      unsetenv("LAMINAR_UI_MORE")
    }
    link.stats = well
    print("every picture drawn")
  }
}

// Switching a Mac that already shares to the app (ShareMove), in a scratch
// home with a stand-in engine (a program that only waits) at the engine's path, so nothing
// real is stopped or loaded.
final class FakeAgent: ShareAgent {
  var calls: [String] = []
  var arguments: [String] = []
  var failLoad = false
  func write(_ arguments: [String]) throws { calls.append("write"); self.arguments = arguments }
  func load() throws {
    if failLoad { throw CocoaError(.executableLoad) }
    calls.append("load")
  }
  func unload() { calls.append("unload") }
  func remove() -> Bool { calls.append("remove"); return true }
  func restart(_ arguments: [String]) { calls.append("restart " + arguments.joined(separator: " ")) }
}

@MainActor func shareMoveTest() throws {
  let fm = FileManager.default
  let root = fm.temporaryDirectory.appendingPathComponent("laminar-move-\(getpid())")
  defer { try? fm.removeItem(at: root) }
  let files = ShareFiles(environment: ["LAMINAR_SHARE_HOME": root.path])
  precondition(files.engine.path.hasPrefix(root.path))
  let probe = ShareMove(files: files, agent: FakeAgent())
  try fm.createDirectory(at: probe.executable.deletingLastPathComponent(), withIntermediateDirectories: true)
  // A copied system binary is killed for its signature; build a tiny one. A failed precondition ends this
  // program without its `defer`s, so the stand-in goes by itself once its parent has.
  let cc = Process()
  cc.executableURL = URL(fileURLWithPath: "/usr/bin/cc")
  cc.arguments = ["-x", "c", "-o", probe.executable.path, "-"]
  let source = Pipe()
  cc.standardInput = source
  try cc.run()
  source.fileHandleForWriting.write(Data("#include <unistd.h>\nint main(void) { while (getppid() != 1) sleep(1); }\n".utf8))
  try source.fileHandleForWriting.close()
  cc.waitUntilExit()
  precondition(cc.terminationStatus == 0)
  var started: [Process] = []
  func engine(_ arguments: [String]) {
    let p = Process()
    p.executableURL = probe.executable
    p.arguments = arguments
    try! p.run()
    started.append(p)
    for _ in 0..<30 where !probe.running().contains(where: { $0.pid == p.processIdentifier }) { usleep(100_000) }
  }
  defer { for p in started where p.isRunning { p.terminate() } }
  let studio = ["--desktop", "main", "--control", "--bind", "100.64.0.12:49761", "--pair-auto"]
  engine(studio)
  engine(["--speaker-guard"])
  let found = probe.running()
  precondition(found.count == 1, "speaker guard is not an engine: \(found)")
  precondition(found[0].arguments == studio, "\(found[0].arguments)")
  let settings = probe.existing()
  // It listened on Tailscale only, and keeps that.
  precondition(settings == ShareSettings(bind: "100.64.0.12:49761", control: true, lan: false), "\(String(describing: settings))")
  // Settings from before the choice stay on Tailscale only. A Mac that shares for the first time is on this network too.
  let old = try JSONDecoder().decode(ShareSettings.self, from: Data(#"{"bind":"100.64.0.12:49761","control":true}"#.utf8))
  precondition(!old.lan && !old.arguments.contains("--lan"))
  precondition(!old.page && !old.arguments.contains("--page"))
  let home = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-first-\(getpid())")
  defer { try? FileManager.default.removeItem(at: home) }
  let first = ShareFiles(environment: ["LAMINAR_SHARE_HOME": home.path])
  let reading = { (text: String) in
    try FileManager.default.createDirectory(at: first.settings.deletingLastPathComponent(), withIntermediateDirectories: true)
    try Data(text.utf8).write(to: first.settings)
    return ShareModel(files: first).settings
  }
  let fresh = ShareModel(files: first).settings.arguments, chosen = ShareSettings(control: false, lan: true).arguments
  // Read from disk, as an older one's are: nothing about the network means Tailscale only.
  let before = try reading(#"{"bind":"100.64.0.12:49761","control":true}"#)
  precondition(before == settings && !before.arguments.contains("--lan"), "\(before)")
  precondition(try! reading("not readable") == ShareSettings(bind: ShareSettings.before))
  precondition(try! !reading(#"{"bind":"","control":true,"lan":false}"#).lan && reading(#"{"lan":true}"#).lan)
  // A Mac from before 8789 saved no address, and keeps its port. Later ones save theirs.
  precondition(try! reading(#"{"bind":"","control":true}"#).arguments.contains("auto:49761"))
  let written = String(decoding: try JSONEncoder().encode(ShareSettings.first), as: UTF8.self)
  precondition(try! reading(written) == .first && ShareSettings.first.arguments.contains("auto:8789"))
  precondition(fresh.contains("--lan") && fresh.contains("auto:8789") && fresh.contains("--control"), "\(fresh)")
  precondition(chosen.contains("--lan") && chosen.contains("auto:8789") && chosen.contains("--view-only"), "\(chosen)")
  let browser = ShareModel(files: first)
  precondition(!browser.settings.page && !fresh.contains("--page"))
  browser.setPage(true)
  precondition(!browser.on && ShareModel(files: first).settings == ShareSettings(lan: true, page: true))
  browser.setLan(false)
  let savedPage = ShareModel(files: first).settings
  precondition(savedPage == ShareSettings(page: true))
  precondition(savedPage.arguments == ["--desktop", "virtual", "--share", "--bind", "auto:8789", "--page", "0", "--control"])
  precondition(ShareMove.settings(from: savedPage.arguments) == savedPage)
  browser.setPage(false)
  precondition(ShareModel(files: first).settings == ShareSettings())

  // A failed load starts the old engine again with its own arguments.
  let failing = FakeAgent()
  failing.failLoad = true
  var move = ShareMove(files: files, agent: failing)
  do { try move.run(settings!); preconditionFailure("load should fail") } catch {}
  precondition(move.log.contains("old engine started again")
    && failing.calls == ["write", "unload", "restart " + found[0].arguments.joined(separator: " ")], "\(move.log) \(failing.calls)")

  // First move: settings and agent written, old engine stopped, agent loaded.
  engine(studio)
  // A newer engine is in its place by then, and the old one that runs from a file that is gone has to stop too.
  let newer = root.appendingPathComponent("Newer.app")
  try fm.copyItem(at: files.engine, to: newer)
  _ = try fm.replaceItemAt(files.engine, withItemAt: newer)
  precondition(probe.running().map(\.arguments) == [studio], "\(probe.running())")
  let agent = FakeAgent()
  move = ShareMove(files: files, agent: agent)
  try move.run(settings!)
  precondition(agent.calls == ["write", "unload", "load"], "\(agent.calls)")
  precondition(agent.arguments == ["--desktop", "virtual", "--share", "--bind", "100.64.0.12:49761", "--control"], "\(agent.arguments)")
  precondition(probe.running().isEmpty, "old engine still running")
  let saved = try JSONDecoder().decode(ShareSettings.self, from: Data(contentsOf: files.settings))
  precondition(saved == settings)
  // Again, with nothing to stop.
  var again = ShareMove(files: files, agent: agent)
  try again.run(settings!)
  precondition(again.log.contains("old engine stopped (0)") && agent.calls == ["write", "unload", "load", "write", "unload", "load"], "\(again.log)")
  // An engine that didn't start here (`renew` took it back) stays out, also when sharing is turned on again. The next one goes in.
  var carried = files
  carried.embedded = root.appendingPathComponent("Carried.app")
  func engine(_ url: URL, build: String) throws {
    try fm.createDirectory(at: url.appendingPathComponent("Contents"), withIntermediateDirectories: true)
    precondition(NSDictionary(dictionary: ["LaminarBuild": build]).write(to: url.appendingPathComponent("Contents/Info.plist"), atomically: true))
  }
  let kept = UserDefaults.standard.string(forKey: ShareMove.bad)
  defer { UserDefaults.standard.set(kept, forKey: ShareMove.bad) }
  try engine(files.engine, build: "1")
  try engine(carried.embedded, build: "2")
  UserDefaults.standard.set(ShareMove.version(carried.embedded), forKey: ShareMove.bad)
  var back = ShareMove(files: carried, agent: agent)
  try back.run(settings!)
  precondition(ShareMove.version(files.engine) == " 1", "the engine that didn't start is back: \(back.log)")
  try engine(carried.embedded, build: "3")
  try back.run(settings!)
  precondition(ShareMove.version(files.engine) == " 3", "\(back.log)")
  // After an update: a new engine stays if it can be reached as before. If it only says that it can't listen, or
  // nothing at all, the one before comes back, and the copy of it is gone only then.
  let copy = files.engine.deletingLastPathComponent().appendingPathComponent(".Laminar Host.before.app")
  func saying(_ state: String) -> ShareStatus {
    var status = ShareStatus()
    status.state = state
    return status
  }
  func renewed(_ build: String, _ state: String?) throws {
    try engine(carried.embedded, build: build)
    try fm.createDirectory(at: files.agent.deletingLastPathComponent(), withIntermediateDirectories: true)
    try Data().write(to: files.agent)
    let model = ShareModel(files: carried)
    model.look()
    model.status = saying("ready")
    model.renew(within: 4, steady: 2)
    model.status = state.map(saying)
    let end = Date(timeIntervalSinceNow: 20)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1.5))
    precondition(fm.fileExists(atPath: copy.path), "no copy of the engine before while the new one is tried")
    while fm.fileExists(atPath: copy.path), Date() < end { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1)) }
    precondition(!fm.fileExists(atPath: copy.path), "the copy is still there")
  }
  try renewed("4", "ready")
  precondition(ShareMove.version(files.engine) == " 4", "a good engine was taken back")
  try renewed("5", "unreachable")
  precondition(ShareMove.version(files.engine) == " 4", "an engine that can't listen stayed")
  try renewed("6", nil)
  precondition(ShareMove.version(files.engine) == " 4" && UserDefaults.standard.string(forKey: ShareMove.bad) == " 6", "an engine that says nothing stayed")
  // The switch follows the agent, not this window, and can always be turned off.
  try? FileManager.default.removeItem(at: files.agent)
  let model = ShareModel(files: files)
  precondition(!model.on && model.summary == T("Not sharing"))
  try LaunchAgent(files: files).write(ShareSettings().arguments)
  try Data().write(to: files.otherAgent)
  try LaunchAgent(files: files).load()
  precondition(!FileManager.default.fileExists(atPath: files.otherAgent.path), "two login items for one engine")
  model.look()
  precondition(model.on && !model.sharing && model.line == T("Starting…"), model.line)
  precondition(ShareModel(files: files).on, "a reopened window must show the switch on")
  model.look(now: Date(timeIntervalSinceNow: 60))
  let patience = Date(timeIntervalSinceNow: 10)
  while model.quiet != .trying && Date() < patience { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02)) }
  precondition(model.quiet == .trying && model.on && model.line == T("Not running yet. macOS will keep trying."), model.line)
  try Data().write(to: files.otherAgent)
  model.turnOff()
  precondition(!model.on && model.shown == nil && model.error.isEmpty)
  precondition(![files.agent, files.otherAgent].contains { FileManager.default.fileExists(atPath: $0.path) })
  // Another choice of network reaches the engine and the disk at once, both ways, and starts nothing by itself.
  func lan(_ on: Bool, _ why: String) throws {
    let now = try JSONDecoder().decode(ShareSettings.self, from: Data(contentsOf: files.settings))
    precondition(now.lan == on, "\(why): the choice isn't on disk")
    guard let data = try? Data(contentsOf: files.agent) else { return precondition(!model.on, "\(why): the engine has no login item") }
    let plist = try PropertyListSerialization.propertyList(from: data, format: nil) as! [String: Any]
    precondition((plist["ProgramArguments"] as! [String]).contains("--lan") == on, "\(why): the engine listens as before")
  }
  for on in [true, false] {
    model.setLan(on)
    precondition(!model.on, "a choice of network switched sharing on")
    try lan(on, "not sharing, local networks \(on)")
  }
  model.start()
  model.look()
  for on in [true, false, true] {
    model.setLan(on)
    precondition(model.error.isEmpty, model.error)
    try lan(on, "sharing, local networks \(on)")
  }
  model.turnOff()
  print("Share move: \(move.log.joined(separator: "; "))")
}

/// Command is Ctrl on a PC, Alt for Tab. Nothing stays down there.
@MainActor private func commandKeys(_ link: Link, _ surface: Surface, _ window: NSWindow, got: () -> [(Int32, UInt16)], clear: () -> Void) {
  let sides: [UInt16: UInt] = [55: 0x8, 54: 0x10, 59: 0x1, 56: 0x2, 58: 0x20]
  let bits: [UInt16: NSEvent.ModifierFlags] = [55: .command, 54: .command, 59: .control, 56: .shift, 58: .option]
  var held: [UInt16] = []
  func flags() -> NSEvent.ModifierFlags { held.reduce(into: []) { $0.formUnion(.init(rawValue: bits[$1]!.rawValue | sides[$1]!)) } }
  func event(_ t: NSEvent.EventType, _ code: UInt16, _ text: String = "", again: Bool = false) -> NSEvent {
    NSEvent.keyEvent(with: t, location: .zero, modifierFlags: flags(), timestamp: 0, windowNumber: window.windowNumber,
      context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: again, keyCode: code)!
  }
  func mod(_ code: UInt16, _ down: Bool) {
    if down { held.append(code) } else { held.removeAll { $0 == code } }
    surface.flagsChanged(with: event(.flagsChanged, code))
  }
  // As the system does: a key's release goes through the application, which tells no view of it with Command down.
  func key(_ code: UInt16, _ text: String, _ down: Bool, again: Bool = false) {
    let e = event(down ? .keyDown : .keyUp, code, text, again: again)
    if down { surface.keyDown(with: e) } else { NSApp.sendEvent(e) }
  }
  func check(_ what: String, _ want: [(Int32, UInt16)]) {
    precondition(got().map { $0.0 } == want.map { $0.0 } && got().map { $0.1 } == want.map { $0.1 }, "\(what): \(got())")
    precondition(link.heldHere.isEmpty && link.waiting.isEmpty && !link.commandIsAlt, "\(what): still held \(link.heldHere) \(link.waiting)")
    clear(); held = []
  }
  let V: UInt16 = 9, C: UInt16 = 8, W: UInt16 = 13
  clear()
  mod(55, true); key(V, "v", true); key(V, "v", false); mod(55, false)
  check("Command first, let go last", [(11, 59), (11, V), (12, V), (12, 59)])
  mod(55, true); key(V, "v", true); mod(55, false); key(V, "v", true, again: true); key(V, "v", false)
  check("Command let go first: no v is typed", [(11, 59), (11, V), (12, V), (12, 59)])
  key(V, "v", true); mod(55, true); key(V, "v", true, again: true); key(V, "v", false); mod(55, false)
  check("V first is v, and goes up under Command", [(11, V), (12, V)])
  key(V, "v", true); mod(55, true); key(C, "c", true); key(C, "c", false); key(V, "v", false); mod(55, false)
  check("the next shortcut begins before V is up", [(11, V), (11, 59), (11, C), (12, C), (12, V), (12, 59)])
  mod(56, true); mod(55, true); key(V, "V", true); key(V, "V", false); mod(55, false); mod(56, false)
  check("Shift Command V", [(11, 56), (11, 59), (11, V), (12, V), (12, 59), (12, 56)])
  mod(55, true); mod(58, true); key(V, "v", true); key(V, "v", false); mod(58, false); mod(55, false)
  let option = got()
  precondition(Set(option.map { $0.1 }) == [59, 58, V] && option.filter { $0.0 == 11 }.count == 3 && option.filter { $0.0 == 12 }.count == 3, "Option Command V: \(option)")
  clear()
  mod(54, true); key(C, "c", true); key(C, "c", false); mod(54, false)
  check("the right Command is the right Ctrl", [(11, 62), (11, C), (12, C), (12, 62)])
  mod(59, true); mod(55, true); key(C, "c", true); key(C, "c", false); mod(55, false); mod(59, false)
  check("Control and Command are one Ctrl", [(11, 59), (11, C), (12, C), (12, 59)])
  mod(59, true); mod(55, true); key(C, "c", true); key(C, "c", false); mod(59, false); mod(55, false)
  check("whichever goes up first", [(11, 59), (11, C), (12, C), (12, 59)])
  mod(59, true); key(C, "c", true); key(C, "c", false); mod(59, false)
  check("Control stays Ctrl", [(11, 59), (11, C), (12, C), (12, 59)])
  // The window loses the keyboard with both down: all up there, and what comes later is nothing.
  mod(55, true); key(V, "v", true)
  NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: window)
  key(V, "v", false); mod(55, false)
  check("focus lost in between", [(11, 59), (11, V), (12, V), (12, 0xFFFF)])
  mod(55, true)
  NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: window)
  mod(55, false)
  check("focus lost with Command alone", [(12, 0xFFFF)])
  // A game has the mouse: W is held on while Command comes and goes, and Command alone is nothing.
  let take = Surface.takeMouse
  Surface.takeMouse = { _ in true }
  surface.locked = true
  key(W, "w", true); mod(55, true); key(W, "w", true, again: true); mod(55, false); key(W, "w", true, again: true); key(W, "w", false)
  RunLoop.main.run(until: Date(timeIntervalSinceNow: DoubleTap.window + 0.1))
  check("in a game", [(11, W), (11, W), (12, W)])
  surface.locked = false
  Surface.takeMouse = take
  // As if the key state changed between two ticks in full screen.
  UserDefaults.standard.register(defaults: ["hint.commandTab": true])
  let watch = FullScreenKeys(surface)
  FullPanel.keys = watch
  func tab() { watch.changed(48, true); watch.changed(48, false) }
  mod(55, true); tab()
  precondition(link.heldHere == [55: 58] && link.there(modifiers: 9) == 10)
  mod(55, false)
  check("Command Tab is Alt Tab", [(11, 58), (11, 48), (12, 48), (12, 58)])
  mod(54, true); watch.changed(48, true); mod(54, false); watch.changed(48, false)
  check("right Command up before Tab", [(11, 58), (11, 48), (12, 48), (12, 58)])
  mod(55, true); key(C, "c", true); key(C, "c", false); tab(); mod(56, true); tab(); mod(56, false)
  key(V, "v", true); key(V, "v", false); mod(55, false)
  check("copy, switch, switch back and paste in one hold", [
    (11, 59), (11, C), (12, C), (12, 59), (11, 58), (11, 48), (12, 48),
    (11, 56), (11, 48), (12, 48), (12, 56), (12, 58), (11, 59), (11, V), (12, V), (12, 59)])
  mod(55, true); tab(); surface.cancelInput(); mod(55, false)
  check("focus lost while switching", [(11, 58), (11, 48), (12, 48), (12, 0xFFFF)])
  // The person's choice: the Windows key, as before. And a Mac gets Command.
  link.setCommandCtrl(false); clear()
  mod(55, true); key(V, "v", true); key(V, "v", false); mod(55, false)
  check("chosen as the Windows key", [(11, 55), (11, V), (12, V), (12, 55)])
  mod(55, true); tab(); mod(55, false)
  check("Windows Tab", [(11, 55), (11, 48), (12, 48), (12, 55)])
  link.setCommandCtrl(true); link.remoteMac = true; clear()
  mod(55, true); key(V, "v", true); key(V, "v", false); mod(55, false)
  check("to a Mac", [(11, 55), (11, V), (12, V), (12, 55)])
  let once: [(Int32, UInt16)] = [(11, 55), (11, 48), (12, 48), (12, 55)]
  mod(55, true); tab(); mod(55, false)
  check("Command Tab to a Mac", once)
  mod(55, true); watch.changed(48, true); key(48, "\t", true); key(48, "\t", false); watch.changed(48, false); mod(55, false)
  check("the watcher saw Tab first", once)
  mod(55, true); key(48, "\t", true); tab(); key(48, "\t", false); mod(55, false)
  check("AppKit saw Tab first", once)
  FullPanel.keys = nil
  link.remoteMac = false
  precondition(link.there(modifiers: 9) == 12 && link.there(modifiers: 5) == 4 && link.there(modifiers: 2) == 2)
  print("Command is Ctrl on a PC, Alt for Tab, and nothing stays down")
}
