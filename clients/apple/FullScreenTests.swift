// Whether the Mac app keeps full screen for a computer, through every way in and out of a session.
// clients/apple/full-screen-test.sh builds it and runs it in a virtual Mac: it takes the whole screen.
#if FULL_SCREEN_TEST
import SwiftUI

@MainActor enum Trial {
  static let sessions = Sessions()
  static var link: Link { sessions.link(saved.id) }
  static let part = ProcessInfo.processInfo.environment["PART"] ?? "all"
  static let initial: FullScreenStyle = ProcessInfo.processInfo.environment["KIND"] == "space" ? .macOS : .borderless
  static var kind: FullScreenStyle { saved.fullScreenStyle ?? .borderless }
  static var failed = 0
  /// STRIP=32: this display pretends to have a camera, with so many points beside it.
  static var strip: CGFloat? = ProcessInfo.processInfo.environment["STRIP"].flatMap(Double.init).map { CGFloat($0) }
  static var saved: Computer {
    get { UserDefaults.standard.data(forKey: "computer").flatMap { try? JSONDecoder().decode(Computer.self, from: $0) }
      ?? Computer(id: "a", address: "a", name: "Workshop", pinID: "a") }
    set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "computer") }
  }
  static func say(_ s: String) { FileHandle.standardOutput.write(Data((String(format: "%8.2f ", ProcessInfo.processInfo.systemUptime) + s + "\n").utf8)) }
  static func wait(_ s: Double) async { try? await Task.sleep(for: .seconds(s)) }
  static var window: NSWindow? { NSApp.windows.first { $0.isVisible && $0.identifier?.rawValue.hasPrefix("stream") == true } }
  static var full: Bool { window.map { w in
    guard let screen = w.screen else { return false }
    if kind == .macOS {
      // STRIP can't put a camera on the virtual Mac for AppKit.
      var frame = screen.frame
      let top = screen.safeAreaInsets.top
      if top > 0 { frame.size.height -= max(top, frame.maxY - screen.visibleFrame.maxY) }
      return w.styleMask.contains(.fullScreen) && !FullPanel.has(w) && w.frame == frame && picture == frame.size && link.strip == 0
    }
    return FullPanel.has(w) && !w.styleMask.contains(.fullScreen) && w.frame == screen.frame &&
      picture == screen.frame.size && link.strip == (strip ?? screen.safeAreaInsets.top)
  } ?? false }
  static var picture: CGSize? { link.surface?.bounds.size }

  /// As Link does once the computer has answered. Nothing is dialled here.
  static func connect() {
    link.selected = saved
    if saved.fullScreen == true, let screen = NSScreen.main {
      var size = screen.frame.size
      let camera = strip ?? screen.safeAreaInsets.top
      if kind == .macOS && camera > 0 { size.height -= max(camera, screen.frame.maxY - screen.visibleFrame.maxY) }
      expect("first picture in \(kind) is \(size)", Link.streamSize(saved) == size)
    }
    link.saveComputer = { saved = $0; say("saved: full screen \($0.fullScreen == true)") }
    link.mirror = true  // A resize needs no new connection.
    link.desired = true
    link.active = true
  }
  /// The menu's Full screen, the shortcuts and the green button all end here.
  static func toggle() { window?.turnFullScreen() }

  static func check(_ what: String, full wanted: Bool, within limit: Double = 5) async {
    let began = Date(); var came: Double?
    while Date().timeIntervalSince(began) < limit { if window != nil, full == wanted { came = Date().timeIntervalSince(began); break }; await wait(0.05) }
    await wait(2.5) // and it stays that way
    // The keys go to the picture either way, and a window has its title and buttons back.
    let keys = window?.isKeyWindow == true && link.surface != nil && window?.firstResponder === link.surface
    let shape = wanted || window?.isFull == false && link.strip == 0 &&
      window?.styleMask.contains([.titled, .closable, .resizable]) == true && window?.standardWindowButton(.closeButton)?.isHidden == false
    let ok = came != nil && window != nil && full == wanted && (saved.fullScreen == true) == wanted && keys && shape
    if !ok { say("frame \(window?.frame ?? .zero) picture \(picture ?? .zero) screen \(window?.screen?.frame ?? .zero) strip \(link.strip) style \(window?.styleMask.rawValue ?? 0) keys \(keys) key window \(NSApp.keyWindow?.identifier?.rawValue ?? "none"), app in front \(NSApp.isActive), first \(String(describing: window?.firstResponder))") }
    if !ok { failed += 1 }
    say("\(ok ? "passed" : "FAILED"): \(what): \(window == nil ? "no window" : full ? "full screen" : "a window")\(came.map { String(format: " after %.1f s", $0) } ?? ""), saved \(saved.fullScreen == true ? "full screen" : "a window")")
  }
  static func expect(_ what: String, _ ok: Bool) { if !ok { failed += 1 }; say("\(ok ? "passed" : "FAILED"): \(what)") }
  static var bars: NSApplication.PresentationOptions { NSApp.presentationOptions.intersection([.hideMenuBar, .autoHideMenuBar, .hideDock, .autoHideDock]) }
  static var takesShortcuts: Bool { NSApp.presentationOptions.contains(.disableProcessSwitching) }
  /// Over the whole display at once, and never back in its old corner. macOS moves
  /// it there as the Dock and the menu bar go away.
  static func jump() async {
    saved = Computer(id: "a", address: "a", name: "Workshop", pinID: "a", fullScreenStyle: FullScreenStyle.borderless.saved)
    connect(); await check("a window first", full: false)
    for n in 1...3 {
      toggle(); let began = Date(); var wrong = Set<String>()
      while Date().timeIntervalSince(began) < 1.5 {
        if let w = window, let screen = w.screen, w.frame != screen.frame { wrong.insert("\(w.frame)") }
        try? await Task.sleep(for: .milliseconds(4))
      }
      expect("in one step \(n)\(wrong.isEmpty ? "" : ", but it was at \(wrong.sorted())")", wrong.isEmpty)
      toggle(); await wait(1.5)
    }
  }
  static func kinds() async {
    saved = Computer(id: "a", address: "a", name: "Workshop", pinID: "a", fullScreen: true, fullScreenStyle: initial.saved)
    connect(); link.controlling = true
    await check("started in \(kind)", full: true)
    let start = kind, other = kind == .macOS ? FullScreenStyle.borderless : .macOS
    let beside = Link()
    beside.start(.init(id: "second", name: "Second"), beside: link, CGSize(width: 1280, height: 800), 1)
    let besideCalls = beside.connects
    let calls = link.connects, save = link.saveComputer
    link.mirror = false // A stray resize would dial again.
    let active = link.$active.sink { if !$0 { expect("the session stayed active", false) } }
    link.saveComputer = {
      if $0.fullScreen != true { expect("never saved the window in between", false) }
      save?($0)
    }
    for (next, twice) in [(other, false), (start, false), (other, true)] {
      if twice {
        let will = start == .macOS ? NSWindow.willExitFullScreenNotification : NSWindow.willEnterFullScreenNotification
        let again = NotificationCenter.default.publisher(for: will, object: window).first().sink { _ in link.setFullScreenStyle(start) }
        link.setFullScreenStyle(next)
        for _ in 0..<100 where kind != start { await wait(0.02) }
        again.cancel()
        expect("changed back during the slide", kind == start)
      } else if next == start {
        beside.setFullScreenStyle(next)
      } else { link.setFullScreenStyle(next) }
      let expected = twice ? start : next
      expect("kept \(expected) for this computer", kind == expected && link.fullScreenStyle == expected)
      expect("both monitors agree", beside.fullScreenStyle == expected && beside.connects == besideCalls)
      await check(twice ? "twice quickly, back in \(kind)" : "changed to \(kind)", full: true)
      expect("the same session has the shortcuts", link.active && !link.changingKind && link.connects == calls && takesShortcuts &&
        FullPanel.keys?.surface === link.surface && bars == [.hideMenuBar, .hideDock])
    }
    active.cancel()
    link.saveComputer = save
    link.mirror = true
    toggle(); await check("out", full: false)
    expect("the shortcuts and bars are back", !takesShortcuts && bars == [])
    toggle(); await check("in again, \(kind)", full: true)
    expect("the picture has the shortcuts", takesShortcuts && bars == [.hideMenuBar, .hideDock])
    let first = saved
    link.disconnect(); await wait(1)
    saved = Computer(id: "b", address: "b", name: "Studio", pinID: "b", fullScreen: true, fullScreenStyle: other.saved)
    connect(); await check("another computer starts in \(other)", full: true)
    link.disconnect(); await wait(1)
    saved = first
    connect(); await check("the first still starts in \(start)", full: true)
    finish()
  }
  /// These keys have to come from outside the virtual Mac.
  static func keys() async {
    connect(); await wait(2); if !full { toggle() }
    await check("full screen", full: true)
    link.remoteMac = true
    link.physicalKeys = true
    link.controlling = true
    await wait(0.3)
    let away: NSApplication.PresentationOptions = [.hideMenuBar, .hideDock]
    expect("the picture takes the shortcuts", takesShortcuts && bars == away)
    link.reconnecting = Date()
    expect("while reconnecting they stay here", !takesShortcuts)
    link.reconnecting = nil
    window?.makeFirstResponder(nil); await wait(0.1)
    expect("away from the picture they stay here", !takesShortcuts)
    window?.makeFirstResponder(link.surface); await wait(0.1)
    expect("back on the picture", takesShortcuts)
    nonisolated(unsafe) var sent: [Action] = []
    Link.sent = { if [11, 12].contains($0.kind) { sent.append($0) } }
    let presses: [(UInt16, String, UInt16, UInt16)] = [
      (48, "cmd", 55, 1), (48, "cmd shift", 55, 9), (49, "cmd", 55, 1),
      (126, "ctrl", 59, 4), (124, "ctrl", 59, 4)]
    for (key, name, modifier, flags) in presses {
      sent = []
      say("press \(key) \(name)"); await wait(3)
      let got = sent.filter { $0.key == key }
      let held = sent.filter { $0.key == modifier }
      let shift = sent.filter { $0.key == 56 }
      expect("\(name) \(key) once: \(sent.map { ($0.kind, $0.key, $0.modifiers) })",
        got.map(\.kind) == [11, 12] && got.first?.modifiers == flags && held.map(\.kind) == [11, 12]
          && shift.map(\.kind) == (flags == 9 ? [11, 12] : []) && link.heldHere.isEmpty)
      expect("still in front with the bars away", NSApp.isActive && full && takesShortcuts && bars == away)
    }
    link.toggleControls.send(); await wait(0.5)
    expect("the menu gives the shortcuts back", link.controlsOpen && !takesShortcuts && bars == away)
    sent = []
    say("press 48 cmd"); await wait(3)
    expect("Command-Tab leads out", !NSApp.isActive && !takesShortcuts && !sent.contains { $0.key == 48 })
    say("press 48 cmd"); await wait(3)
    expect("and back", NSApp.isActive && full && bars == away)
    if link.controlsOpen { link.toggleControls.send(); await wait(0.5) }
    expect("the picture takes the shortcuts again", takesShortcuts)
    link.controlling = false
    expect("view only gives them back", !takesShortcuts && bars == away)
    sent = []
    say("press 48 cmd"); await wait(3)
    expect("Command-Tab leads out in view only", !NSApp.isActive && !sent.contains { $0.key == 48 })
    finish()
  }
  /// What the display shows, for a look at it: SHOTS is a folder.
  static func shot(_ name: String) async {
    guard let to = ProcessInfo.processInfo.environment["SHOTS"] else { return }
    say("shot \(to)/\(name)"); await wait(3)
  }
  /// Displays with a camera and without one, in turn. The virtual Mac has one display, which only says so.
  static func displays() async {
    let made = strip, away: NSApplication.PresentationOptions = [.hideMenuBar, .hideDock]
    connect(); await wait(2); if !full { toggle() }
    await check("full screen", full: true)
    // Green where the picture is, so that whatever else shows at an edge is seen.
    if let s = link.surface { let green = NSView(frame: s.bounds); green.wantsLayer = true; green.layer?.backgroundColor = NSColor.green.cgColor; green.autoresizingMask = [.width, .height]; s.addSubview(green) }
    link.controlling = true; await wait(0.3)
    expect("this Mac's bars are away", bars == away && takesShortcuts); await shot("picture")
    link.toggleControls.send(); await wait(0.8)
    expect("with Laminar's menu open too: \(link.controlsOpen)", link.controlsOpen && bars == away && !takesShortcuts); await shot("menu")
    link.toggleControls.send(); await wait(0.5)
    let size = picture; let alert = NSAlert(); alert.messageText = "A dialog"
    alert.beginSheetModal(for: window!) { _ in }; await wait(1)
    expect("with a dialog on the window too: \(picture ?? .zero)", bars == away && !takesShortcuts && picture == size); await shot("dialog")
    window!.endSheet(alert.window); await wait(1)
    expect("and after it", bars == away && takesShortcuts); await shot("after")
    RunLoop.main.add(Timer(timeInterval: 1, repeats: false) { _ in MainActor.assumeIsolated { expect("with a dialog of its own too", bars == away && !takesShortcuts); NSApp.abortModal() } }, forMode: .common)
    let own = NSAlert(); own.messageText = "Another"; own.runModal(); await wait(1)
    expect("and after that", bars == away && takesShortcuts)
    NSWorkspace.shared.open(URL(fileURLWithPath: "/System/Applications/TextEdit.app")); await wait(3)
    expect("another app is in front", !NSApp.isActive && !takesShortcuts); await shot("other")
    // The real key, from outside: only this way back and out again counts.
    say("press 48 cmd"); await wait(3); expect("Command-Tab back", NSApp.isActive && bars == away && takesShortcuts); await shot("back")
    link.toggleControls.send(); await wait(0.5)
    expect("the menu gives Command-Tab back", link.controlsOpen && !takesShortcuts)
    say("press 48 cmd"); await wait(3); expect("Command-Tab leads out with the menu open", !NSApp.isActive); await shot("out")
    say("press 48 cmd"); await wait(3); expect("and back again", NSApp.isActive && bars == away)
    finish()
  }
  static func changes() async {
    let made = strip, away: NSApplication.PresentationOptions = [.hideMenuBar, .hideDock]
    connect(); await wait(2); if !full { toggle() }
    await check("full screen", full: true); link.controlling = true
    for i in 1...2 { toggle(); await check("out, \(i)", full: false); expect("the bars are back", bars == [] && !takesShortcuts); await shot("window\(i)"); toggle(); await check("in, \(i)", full: true); expect("and away", bars == away && takesShortcuts) }
    await shot("again")
    if made == nil { finish() }
    strip = 0; NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
    await check("moved to a display without a camera", full: true, within: 8)
    strip = made; NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
    await check("and back to the one with it", full: true, within: 8)
    // Another size of the display, for real.
    let id = CGMainDisplayID(), was = CGDisplayCopyDisplayMode(id)!
    let other = (CGDisplayCopyAllDisplayModes(id, nil) as? [CGDisplayMode] ?? []).first { $0.width != was.width && $0.width >= 1000 }
    if let other {
      CGDisplaySetDisplayMode(id, other, nil); await check("the display became \(other.width)x\(other.height)", full: true, within: 8)
      CGDisplaySetDisplayMode(id, was, nil); await check("and what it was", full: true, within: 8)
    } else { say("this display has one size only: \(was.width)x\(was.height)") }
    link.toggleControls.send(); await wait(0.5) // Command twice, then Command-W
    _ = window?.performKeyEquivalent(with: NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0, windowNumber: window!.windowNumber, context: nil, characters: "w", charactersIgnoringModifiers: "w", isARepeat: false, keyCode: 13)!)
    await wait(1.5); expect("Command-W closed it", window == nil); expect("and the bars are back", bars == [])
    finish()
  }
  /// Command twice, then F: the window changes and the menu closes, both ways.
  static func key() async {
    connect(); await check("a window", full: false); link.controlling = true; await wait(0.3)
    for (way, full) in [("in", true), ("out", false), ("in again", true), ("out again", false)] {
      link.toggleControls.send(); await wait(0.8); let open = link.controlsOpen
      link.surface?.keyDown(with: NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
        windowNumber: window!.windowNumber, context: nil, characters: "f", charactersIgnoringModifiers: "f", isARepeat: false, keyCode: 3)!)
      await check("F, \(way)", full: full)
      expect("the menu was open (\(open)) and is closed (\(!link.controlsOpen))", open && !link.controlsOpen); await shot("key-\(way)")
      if link.controlsOpen { link.toggleControls.send(); await wait(0.5) }
    }
    finish()
  }
  static func computers() async {
    let first = sessions.link("a"), second = sessions.link("b")
    func start(_ link: Link, _ style: FullScreenStyle) {
      link.selected = Computer(id: link.streamID, address: link.streamID,
        name: link === first ? "Workshop" : "Office PC", pinID: link.streamID, fullScreenStyle: style.saved)
      link.mirror = true
      link.desired = true
      link.controlling = true
      link.physicalKeys = true
      link.remoteMac = true
      link.active = true
    }
    func checkKeys(_ link: Link) async {
      guard let window = link.surface?.window, let surface = link.surface else { return expect("a picture", false) }
      window.makeKeyAndOrderFront(nil)
      await wait(1.5)
      expect("keys for \(link.hostName)", window.isKeyWindow && sessions.front === link && sessions.menu === link &&
        FullPanel.keys?.surface === surface && takesShortcuts && !window.isExcludedFromWindowsMenu)
      nonisolated(unsafe) var sent: [UInt32] = []
      Link.sent = { if $0.key == 48 { sent.append(UInt32($0.kind)) } }
      FullPanel.keys?.modifiers(.command)
      FullPanel.keys?.changed(48, true)
      FullPanel.keys?.changed(48, false)
      FullPanel.keys?.modifiers([])
      Link.sent = nil
      expect("Command-Tab went to the picture once", sent == [11, 12])
      for i in 0..<4 {
        surface.flagsChanged(with: NSEvent.keyEvent(with: .flagsChanged, location: .zero,
          modifierFlags: i.isMultiple(of: 2) ? .command : [], timestamp: 10 + Double(i) * 0.05,
          windowNumber: window.windowNumber, context: nil, characters: "", charactersIgnoringModifiers: "",
          isARepeat: false, keyCode: 55)!)
      }
      await wait(0.5)
      expect("Command twice gave the keys back", link.controlsOpen && FullPanel.keys == nil && !takesShortcuts)
      if link.controlsOpen { link.toggleControls.send(); await wait(0.5) }
    }
    for display in NSScreen.screens.prefix(2) {
      for style in FullScreenStyle.allCases {
        start(first, style)
        await wait(1.5)
        start(second, style)
        await wait(1.5)
        guard let a = first.surface?.window, let b = second.surface?.window, a !== b else {
          expect("two windows", false); finish()
        }
        expect("two stream identifiers", [a,b].allSatisfy { $0.identifier?.rawValue.hasPrefix("stream") == true })
        for (w, screen) in [(a, NSScreen.screens[0]), (b, display)] {
          w.setFrame(NSRect(x: screen.visibleFrame.minX + 10, y: screen.visibleFrame.minY + 10, width: 800, height: 500), display: true)
          w.makeKeyAndOrderFront(nil); await wait(0.5)
          w.turnFullScreen(); await wait(2)
          expect("full screen in \(style) on \(screen.frame)", w.screen == screen && w.isFull &&
            w.styleMask.contains(.fullScreen) == (style == .macOS))
        }
        await checkKeys(second)
        await checkKeys(first)
        let other: FullScreenStyle = style == .macOS ? .borderless : .macOS
        first.setFullScreenStyle(other); await wait(3)
        expect("only Workshop changed style", a.isFull && b.isFull && first.fullScreenStyle == other &&
          second.fullScreenStyle == style && FullPanel.has(a) == (other == .borderless) &&
          FullPanel.has(b) == (style == .borderless))
        a.close(); await wait(2)
        expect("closed Workshop, Office PC stayed", !first.active && second.active && b.isVisible && sessions.front === second)
        start(first, style); await wait(2)
        b.makeKeyAndOrderFront(nil); await wait(1.5)
        sessions.end(); await wait(2)
        expect("End session ended Office PC", first.active && !second.active && sessions.front === first && !b.isVisible)
        first.disconnect(); await wait(1.5)
      }
    }
    finish()
  }

  static func finish() -> Never { say(failed == 0 ? "ALL PASSED" : "\(failed) FAILED"); exit(failed == 0 ? 0 : 1) }

  static func run() async {
    if part != "start" { saved.defaults.fullScreenStyle = initial }
    await wait(1)
    switch part {
    case "start": // the last run quit in full screen, or was ended by an update
      expect("kept the style after quitting", kind == initial)
      connect(); await check("the app started anew", full: true); finish()
    case "computers": await computers()
    case "jump": await jump()
    case "displays": await displays()
    case "keys": await keys()
    case "changes": await changes()
    case "kinds": await kinds()
    case "key": saved.fullScreen = nil; await key()
    case "quit", "term":
      saved.fullScreen = true; connect(); await check("before quitting", full: true)
      if failed > 0 { finish() }
      say("quits"); if part == "quit" { NSApp.terminate(nil) } else { kill(getpid(), SIGTERM) }
    default:
      saved = Computer(id: "a", address: "a", name: "Workshop", pinID: "a", fullScreenStyle: initial.saved)
      connect(); await check("the first time", full: false)
      toggle(); await check("the person chose full screen", full: true)
      for gap in [0.05, 0.4, 1, 3] {
        link.disconnect(); await wait(gap); connect(); await check("End session in full screen, back after \(gap) s", full: true)
      }
      window?.close(); await wait(2); connect(); await check("the window closed in full screen", full: true)
      toggle(); await check("the person left full screen", full: false)
      link.disconnect(); await wait(1); connect(); await check("and it stays a window", full: false)
      if let w = window { w.setFrame(w.frame.offsetBy(dx: 20, dy: -20), display: true) }
      toggle(); await check("full screen again", full: true)
      let first = saved; link.disconnect(); await wait(1)
      saved = Computer(id: "b", address: "b", name: "Studio", pinID: "b"); connect(); await check("another computer, last a window", full: false)
      link.disconnect(); await wait(1); saved = first; connect(); await check("back to the first", full: true)
      link.disconnect(); await wait(2)
      NSWorkspace.shared.open(URL(fileURLWithPath: "/System/Applications/TextEdit.app")); await wait(2)
      connect(); await wait(3)
      // macOS brings an app that goes into its own full screen to the front by itself.
      say("in front already: \(NSApp.isActive)"); if !NSApp.isActive { say("press 48 cmd"); await wait(1) }
      await check("another app was in front while it connected", full: true, within: 8)
      link.disconnect(); await wait(2)
      let list = NSApp.windows.first { $0.identifier?.rawValue.hasPrefix("viewer") == true }
      list?.makeKeyAndOrderFront(nil); list?.collectionBehavior.insert(.fullScreenPrimary); list?.toggleFullScreen(nil); await wait(2.5)
      connect(); await check("from a list in full screen", full: true, within: 8)
      finish()
    }
  }
}

@main struct FullScreenTrial: App {
  @ObservedObject private var sessions = Trial.sessions
  init() { LastWindow.watch(); setvbuf(stdout, nil, _IONBF, 0) }
  // The scenes as in Viewer (Client.swift).
  var body: some Scene {
    Window("Laminar", id: "viewer") { List() }.defaultSize(width: 860, height: 620)
    WindowGroup("Laminar", id: "stream", for: String.self) { id in
      if let id = id.wrappedValue, let link = sessions.existing(id) { SessionView(link: link).id(ObjectIdentifier(link)) }
    }
      .defaultLaunchBehavior(.suppressed).restorationBehavior(.disabled).commandsRemoved().defaultSize(width: 1280, height: 800)
  }
  private struct List: View {
    @Environment(\.openWindow) private var open
    var body: some View {
      Text(verbatim: "Computers").frame(minWidth: 680, minHeight: 460)
        .task { Trial.sessions.open = open; await Trial.run() }
    }
  }
}
#endif
