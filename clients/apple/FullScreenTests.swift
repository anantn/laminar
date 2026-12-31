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
    places()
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

  /// The four-second return can land between willExit and didExit in a native Space.
  static func deadline() async {
    let id = CGMainDisplayID(), was = CGDisplayCopyDisplayMode(id)!
    guard let other = (CGDisplayCopyAllDisplayModes(id, nil) as? [CGDisplayMode])?.first(where: {
      $0.width < was.width && $0.width >= 1000
    }) else { expect("a second display mode", false); finish() }
    let frame = NSRect(x: 220, y: 120, width: 850, height: 550)
    let home = Computer.WindowPlace(screens: WindowPlaces.screens, frame: NSStringFromRect(frame), full: true)
    CGDisplaySetDisplayMode(id, other, nil)
    await wait(1)
    let away = Computer.WindowPlace(screens: WindowPlaces.screens,
      frame: NSStringFromRect(NSRect(x: 70, y: 60, width: 800, height: 500)), full: true)
    saved = Computer(id: "deadline", address: "deadline", fullScreen: true, fullScreenStyle: .macOS,
                     frame: away.frame, windowPlaces: [home, away])
    connect()
    await check("native Space on the smaller display", full: true)
    // Changing modes can itself block for part of the four seconds.
    var began: TimeInterval?
    let waiting = link.objectWillChange.sink {
      if link.waitingForPlace && began == nil { began = ProcessInfo.processInfo.systemUptime }
    }
    CGDisplaySetDisplayMode(id, was, nil)
    for _ in 0..<100 where began == nil { await wait(0.01) }
    waiting.cancel()
    guard let began else { expect("return began", false); finish() }
    await wait(began + 3.75 - ProcessInfo.processInfo.systemUptime)
    var exited = false
    let done = NotificationCenter.default.publisher(for: NSWindow.didExitFullScreenNotification, object: window)
      .first().sink { _ in exited = true }
    expect("still waiting at the start of exit", link.waitingForPlace)
    toggle()
    for _ in 0..<100 where link.waitingForPlace { await wait(0.01) }
    expect("timer fired before didExit", !link.waitingForPlace && !exited)
    await wait(1.5)
    done.cancel()
    say("visible \(window?.frame ?? .zero), saved \(saved.frame ?? "none")")
    expect("exit kept the returning frame", exited && !full && window?.frame == frame &&
      saved.frame == home.frame && saved.fullScreen != true && saved.windowPlaces?.contains(away) == true)
    link.disconnect()
    saved = Computer(id: "place", address: "place")
    finish()
  }

  static func placement() async {
    let frame = NSRect(x: 520, y: 180, width: 850, height: 550)
    saved = Computer(id: "place", address: "place", frame: NSStringFromRect(frame))
    connect()
    await check("legacy window", full: false)
    guard let w = window else { finish() }
    let original = w.frame
    expect("launch on the saved frame without writing it", original == frame && saved.windowPlaces == nil)
    let id = CGMainDisplayID(), was = CGDisplayCopyDisplayMode(id)!
    let other = (CGDisplayCopyAllDisplayModes(id, nil) as? [CGDisplayMode])?.first { $0.width < was.width && $0.width >= 1000 }
    if let other {
      CGDisplaySetDisplayMode(id, other, nil)
      await wait(1)
      w.setFrameOrigin(NSPoint(x: 40, y: 30))
      await wait(4)
      expect("a displaced window stays unsaved", saved.windowPlaces == nil && w.frame != original)
      CGDisplaySetDisplayMode(id, was, nil)
      await wait(2)
      w.setFrameOrigin(NSPoint(x: 80, y: 60))
      await wait(3)
      expect("restored after the late system move", w.frame == original && saved.windowPlaces == nil)
    }
    w.setFrameOrigin(NSPoint(x: 200, y: 100))
    await wait(0.5)
    expect("move saved", saved.windowPlaces?.last?.frame == NSStringFromRect(w.frame))
    w.zoom(nil)
    await wait(1)
    expect("zoom saved", saved.windowPlaces?.last?.zoomed == true)
    link.disconnect()
    await wait(1)
    link.resize(Link.streamSize(saved), Link.streamScreen(saved)?.backingScaleFactor ?? 2)
    let calls = link.connects
    connect()
    link.mirror = false
    await check("zoomed window", full: false)
    expect("zoom needs no resize dial", link.connects == calls)
    link.mirror = true
    expect("zoom restored", window?.isZoomed == true)
    expect("first zoomed picture fits the window", Link.streamSize(saved) == picture)
    if let w = window, let other {
      w.zoom(nil)
      await wait(1)
      w.setFrame(frame, display: true)
      toggle()
      await wait(1)
      CGDisplaySetDisplayMode(id, other, nil)
      await wait(5)
      toggle()
      await wait(1)
      let second = NSRect(x: 70, y: 60, width: 800, height: 500)
      w.setFrame(second, display: true)
      NotificationCenter.default.post(name: NSWindow.didEndLiveResizeNotification, object: w)
      toggle()
      await wait(1)
      expect("second frame saved under full screen", saved.frame == NSStringFromRect(second))
      CGDisplaySetDisplayMode(id, was, nil)
      await wait(5)
      expect("already full after return", full)
      toggle()
      await wait(1)
      expect("leave full screen at the first frame", w.frame == frame && saved.frame == NSStringFromRect(frame))
      CGDisplaySetDisplayMode(id, other, nil)
      await wait(1)
      CGDisplaySetDisplayMode(id, was, nil)
      await wait(1)
      toggle()
      await wait(4)
      expect("a full-screen command wins while displays settle", full && saved.fullScreen == true)
      CGDisplaySetDisplayMode(id, other, nil)
      await wait(1)
      toggle()
      await wait(4)
      expect("leaving during the wait wins too", !full && saved.fullScreen != true)
      expect("early exit restores the second frame", w.frame == second && saved.frame == NSStringFromRect(second))
      link.disconnect()
      saved = Computer(id: "place", address: "place")
      CGDisplaySetDisplayMode(id, was, nil)
    }
    finish()
  }

  static func placementOrders() {
    let primary = Computer.WindowScreen(name: "main", bounds: CGRect(x: 0, y: 0, width: 1920, height: 1080))
    let left = Computer.WindowScreen(name: "left", bounds: CGRect(x: -1600, y: 0, width: 1600, height: 900))
    let a = Computer.WindowPlace(screens: [left, primary], frame: "{{220, 120}, {850, 550}}", full: true)
    let b = Computer.WindowPlace(screens: [primary], frame: "{{70, 60}, {800, 500}}", full: true)
    let computer = Computer(id: "places", address: "places", windowPlaces: [a, b])
    func check(_ order: String, _ start: Int) -> Bool {
      var want = [a, b], here = start, actual = want[start], now = 0.0
      var memory = WindowPlaces(computer, actual.screens)
      for event in order {
        switch event {
        case "A", "B":
          here = event == "A" ? 0 : 1
          actual.screens = want[here].screens
          memory.changed(actual.screens, now: now)
        case "T":
          now += 5
          if let target = memory.settled(now: now) {
            if actual.full && target.full { memory.exitPlace = target } else { actual = target }
          }
        default:
          if actual.full {
            memory.beginExit()
            if let target = memory.exitPlace { actual = target; memory.exitPlace = nil }
            actual.full = false
            want[here].full = false
            _ = memory.save(actual, personal: true)
          }
          if event == "M" {
            actual.frame = "{{95, 80}, {900, 600}}"
            want[here].full = false
            want[here].frame = actual.frame
            _ = memory.save(actual, personal: true)
          }
        }
        if !want.allSatisfy(memory.entries.contains) { return false }
      }
      return true
    }
    func visit(_ order: String) -> Bool {
      if order.count == 5 {
        for start in 0...1 where !check(order, start) { say("start \(start), \(order)"); return false }
        return true
      }
      return "ABTEM".filter { !order.contains($0) }.allSatisfy { visit(order + String($0)) }
    }
    expect("only personal moves and exits change either place in all 240 sequences", visit(""))
  }

  static func places() {
    placementOrders()
    typealias Screen = Computer.WindowScreen
    let left = Screen(name: "ASUS VE278", bounds: CGRect(x: -1920, y: 0, width: 1920, height: 1080))
    let edge = CGRect(x: -200, y: 100, width: 1000, height: 700)
    expect("normal frame follows a full panel to a narrower screen",
      left.bounds.contains(WindowPlaces.onScreen(edge, left.bounds, left.bounds)))
    let right = Screen(name: left.name, bounds: CGRect(x: 3440, y: 0, width: 1920, height: 1080))
    let three = [left, right, Screen(name: "Dell AW3418DW", bounds: CGRect(x: 0, y: 0, width: 3440, height: 1440))]
    let first = [Screen(name: "Virtual", bounds: CGRect(x: 0, y: 0, width: 1536, height: 2048))]
    let other = [Screen(name: "Virtual", bounds: CGRect(x: 0, y: 0, width: 2560, height: 1600))]
    let frame = NSStringFromRect(CGRect(x: -1810, y: 55, width: 1200, height: 800))
    var computer = Computer(id: "studio", address: "studio", fullScreen: true, frame: frame)
    var memory = WindowPlaces(computer, three)
    let home = memory.target
    expect("old frame on the left ASUS", home?.frame == frame && home?.full == true)
    memory.changed(first, now: 11)
    memory.changed(other, now: 13)
    let moved = Computer.WindowPlace(screens: other, frame: NSStringFromRect(CGRect(x: 100, y: 20, width: 850, height: 600)), full: false, zoomed: true)
    expect("the second change starts another four seconds", memory.settled(now: 15) == nil && memory.until != nil)
    expect("system move ignored", !memory.save(moved))
    expect("no entry on the virtual screen", memory.settled(now: 24) == nil)
    expect("close on the virtual screen", WindowPlaces(computer, three).target == home)
    expect("resize during the session", memory.save(moved))
    memory.changed(three, now: 37)
    expect("wait for the host", memory.settled(now: 40) == nil)
    expect("back in full screen", memory.settled(now: 41) == home)
    expect("already full on the left", home?.matches(left.bounds, screen: left.bounds, full: true, zoomed: false) == true)
    expect("full on the wrong ASUS", home?.matches(right.bounds, screen: right.bounds, full: true, zoomed: false) == false)
    memory.changed(other, now: 45)
    var drag = moved
    drag.zoomed = false
    expect("drag while displays settle", memory.save(drag, personal: true))
    expect("late system move ignored", !memory.save(moved) && memory.settled(now: 49) == drag)
    let actual = NSRectFromString(drag.frame!)
    expect("already in place", drag.matches(actual, screen: other[0].bounds, full: false, zoomed: false))
    expect("displaced", !drag.matches(actual.offsetBy(dx: 50, dy: 0), screen: other[0].bounds, full: false, zoomed: false))
    expect("already zoomed", moved.matches(other[0].bounds, screen: other[0].bounds, full: false, zoomed: true))
    var missing = WindowPlaces(computer, other)
    expect("missing at launch", missing.target == nil && missing.save(moved))
    computer.windowPlaces = missing.entries
    computer.frame = moved.frame
    computer.fullScreen = nil
    expect("the two places survive", WindowPlaces(computer, other).target == moved && WindowPlaces(computer, three).target?.frame == frame)
    for n in 1...9 {
      var next = moved
      next.screens[0].bounds.size.width += CGFloat(n)
      missing.changed(next.screens, now: Double(n))
      _ = missing.settled(now: Double(n) + 4)
      _ = missing.save(next)
    }
    expect("last eight arrangements", missing.entries.count == 8 && missing.entries.first?.screens.first?.bounds.width == 2562)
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
    case "jump": await jump(); finish()
    case "displays": await displays()
    case "placement": await placement()
    case "deadline": await deadline()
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
