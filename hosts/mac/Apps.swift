import AppKit

/// One program for a viewer who picked it under "Start in": its front window comes forward and fills the
/// screen between the menu bar and the Dock. Not macOS's own full screen, which is a Space of its own that
/// the screen helper (Screen.swift) could not put back after a lost link.
/// Through the accessibility calls, as there. Nothing here asks for the permission.
enum OneApp {
  private struct Filled {
    var window: AXUIElement, pid: pid_t
    var before: CGRect, minimized: Bool
    var frame: CGRect, display: CGDirectDisplayID
  }
  // Only core's one thread for opened programs uses it.
  nonisolated(unsafe) private static var filled: Filled?
  /// The one the viewer sees. Set before the session's first picture, and nothing opens before that.
  nonisolated(unsafe) static var screen = CGMainDisplayID()

  static func register() {
    live_apps(
      Apps(
        list: { out, size in
          let text = Array(OneApp.list().utf8.prefix(Int(size)))
          if let out { memcpy(out, text, text.count) }
          return numericCast(text.count)
        },
        show: { path, wait in path.map { OneApp.show(String(cString: $0), seconds: Double(wait) / 1000) } ?? false },
        again: { path, _ in path.map { OneApp.again(String(cString: $0)) } ?? false },
        back: { OneApp.back() }))
  }

  /// Programs with a window first, the front one leading, then those without.
  private static func list() -> String {
    guard AXIsProcessTrusted() else { return "" }
    let start = DispatchTime.now().uptimeNanoseconds
    defer { note("programs listed, us", (DispatchTime.now().uptimeNanoseconds - start) / 1000) }
    let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    var order: [pid_t: Int] = [:]
    for w in info as? [[String: Any]] ?? [] where w[kCGWindowLayer as String] as? Int == 0 {
      if let pid = w[kCGWindowOwnerPID as String] as? pid_t, order[pid] == nil { order[pid] = order.count }
    }
    return NSWorkspace.shared.runningApplications
      .filter { $0.activationPolicy == .regular && !ours($0) }
      .sorted { order[$0.processIdentifier] ?? .max < order[$1.processIdentifier] ?? .max }
      .compactMap { app in app.bundleURL.map { "\($0.path)\t\(app.localizedName ?? $0.deletingPathExtension().lastPathComponent)\n" } }
      .joined()
  }
  private static func ours(_ app: NSRunningApplication) -> Bool {
    app.processIdentifier == getpid() || app.bundleURL == Bundle.main.bundleURL
      || ["in.kix.laminar", "com.dreambard.laminar"].contains { app.bundleIdentifier?.hasPrefix($0) == true }
  }

  private static func value(_ e: AXUIElement, _ key: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, key as CFString, &v) == .success ? v : nil
  }
  private static func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = value(e, kAXPositionAttribute), CFGetTypeID(p) == AXValueGetTypeID(),
      let s = value(e, kAXSizeAttribute), CFGetTypeID(s) == AXValueGetTypeID() else { return nil }
    var r = CGRect.zero
    guard AXValueGetValue(p as! AXValue, .cgPoint, &r.origin), AXValueGetValue(s as! AXValue, .cgSize, &r.size)
    else { return nil }
    return r
  }
  /// Where it ended up: many windows have a smallest or a fixed size.
  private static func put(_ w: AXUIElement, _ r: CGRect) -> CGRect? {
    var p = r.origin, s = r.size
    guard let point = AXValueCreate(.cgPoint, &p), let size = AXValueCreate(.cgSize, &s) else { return nil }
    // Size is limited by the display it is on, so move, size, then move.
    AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, point)
    AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, size)
    AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, point)
    return frame(w)
  }
  /// The viewer's screen without the menu bar and the Dock, from the main one's top left.
  private static func room() -> CGRect? {
    DispatchQueue.main.sync {
      guard let main = NSScreen.screens.first else { return nil }
      let v = (NSScreen.screens.first { $0.displayID == screen } ?? main).visibleFrame
      return CGRect(x: v.minX, y: main.frame.maxY - v.maxY, width: v.width, height: v.height)
    }
  }
  /// The window in front, not a dialog or a panel. One in the Dock only if there is no other.
  private static func window(_ app: AXUIElement) -> AXUIElement? {
    var all: [AXUIElement] = []
    for key in [kAXFocusedWindowAttribute, kAXMainWindowAttribute] {
      if let w = value(app, key), CFGetTypeID(w) == AXUIElementGetTypeID() { all.append(w as! AXUIElement) }
    }
    all += value(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
    let ordinary = all.filter { value($0, kAXSubroleAttribute) as? String == kAXStandardWindowSubrole }
    return ordinary.first { value($0, kAXMinimizedAttribute) as? Bool != true } ?? ordinary.first
  }

  private static func show(_ path: String, seconds: Double) -> Bool {
    guard AXIsProcessTrusted() else { return false }
    let until = Date().addingTimeInterval(seconds)
    while true {
      for app in NSWorkspace.shared.runningApplications where app.bundleURL?.path == path && !app.isTerminated {
        let element = AXUIElementCreateApplication(app.processIdentifier)
        AXUIElementSetMessagingTimeout(element, 1)
        if let w = window(element) {
          fill(app, element, w)
          return true
        }
      }
      if Date() >= until { return false }
      usleep(100_000)
    }
  }
  private static func fill(_ app: NSRunningApplication, _ element: AXUIElement, _ w: AXUIElement) {
    AXUIElementSetMessagingTimeout(w, 1)
    // Chosen again after a lost link, and still as we left it: its own place is the one from then.
    let old = filled.flatMap { f in CFEqual(f.window, w) && f.display == screen && f.frame == frame(w) ? f : nil }
    if old == nil { back() }
    let hidden = value(w, kAXMinimizedAttribute) as? Bool == true
    let (before, minimized) = (old?.before ?? frame(w), old?.minimized ?? hidden)
    if hidden { AXUIElementSetAttributeValue(w, kAXMinimizedAttribute as CFString, kCFBooleanFalse) }
    // macOS may ignore `activate` from a program that isn't in front itself.
    app.unhide()
    app.activate()
    AXUIElementSetAttributeValue(element, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    AXUIElementPerformAction(w, kAXRaiseAction as CFString)
    // One in full screen fills its Space already, and goes on doing so.
    if value(w, "AXFullScreen") as? Bool == true { return }
    guard let before, let room = room(), let now = put(w, room) else { return }
    filled = Filled(window: w, pid: app.processIdentifier, before: before, minimized: minimized, frame: now, display: screen)
  }
  /// The screen has another size, or its helper put the window back while the link was lost.
  private static func again(_ path: String) -> Bool {
    guard var f = filled, let app = NSRunningApplication(processIdentifier: f.pid), app.bundleURL?.path == path,
      app.isActive, let now = frame(f.window), let room = room() else { return false }
    // macOS moves a window that no longer fits or keeps its size. Other changes are the person's.
    guard now == f.before || now.origin == f.frame.origin || now.size == f.frame.size else {
      filled = nil
      return false
    }
    guard let after = put(f.window, room) else { return false }
    (f.frame, f.display) = (after, screen)
    filled = f
    return true
  }
  private static func back() {
    guard let f = filled else { return }
    filled = nil
    // The screen helper may have been first, or the person moved it.
    guard frame(f.window) == f.frame else { return }
    _ = put(f.window, f.before)
    if f.minimized { AXUIElementSetAttributeValue(f.window, kAXMinimizedAttribute as CFString, kCFBooleanTrue) }
  }
}
