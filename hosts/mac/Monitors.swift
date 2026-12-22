import AppKit

/// This Mac's own monitors, for a viewer that asks for one of them (core/live/src/monitors.rs).
/// While a viewer's display stands in for them they all repeat it, so the list from before stays.
enum Monitors {
  private static let lock = NSLock()
  nonisolated(unsafe) private static var text = ""

  @MainActor static func register(during screen: SessionScreen) {
    refresh(during: screen)
    NotificationCenter.default.addObserver(
      forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
    ) { _ in MainActor.assumeIsolated { refresh(during: screen) } }
    live_monitors { out, size in
      let text = Monitors.lock.withLock { Array(Monitors.text.utf8.prefix(Int(size))) }
      if let out { memcpy(out, text, text.count) }
      return numericCast(text.count)
    }
  }
  @MainActor static func refresh(during screen: SessionScreen) {
    guard !screen.active else { return }
    let now = list()
    lock.withLock { text = now }
  }
  /// The main one first, as NSScreen has them. Mirrors count as the one they repeat.
  @MainActor private static func list() -> String {
    NSScreen.screens.compactMap { screen in
      let d = screen.displayID
      guard CGDisplayVendorNumber(d) != 0x4c41, let mode = CGDisplayCopyDisplayMode(d) else { return nil }
      let at = CGDisplayBounds(d).origin
      let (w, h) = streamed(mode.pixelWidth, mode.pixelHeight)
      return "\(id(d))\t\(screen.localizedName)\t\(Int(at.x))\t\(Int(at.y))\t\(w)\t\(h)\n"
    }.joined()
  }
  /// The size a screen is sent at: its own, or for one larger than a session can
  /// carry (pair::fits), such as a 5K one, the largest of its shape. The capture
  /// scales it.
  static func streamed(_ w: Int, _ h: Int) -> (Int, Int) {
    let k = min(1, 3840 / Double(max(w, h)), (3840 * 2160 / Double(w * h)).squareRoot())
    return k == 1 ? (w, h) : (Int(Double(w) * k) & ~1, Int(Double(h) * k) & ~1)
  }
  /// The same after a restart, which a display's number is not.
  private static func id(_ d: CGDirectDisplayID) -> String {
    guard let u = CGDisplayCreateUUIDFromDisplayID(d)?.takeRetainedValue() else { return "" }
    return (CFUUIDCreateString(nil, u) as String).replacingOccurrences(of: "-", with: "")
  }
  @MainActor static func has(_ wanted: String) -> Bool { NSScreen.screens.contains { id($0.displayID) == wanted } }
  /// The one this session shows, or the main one.
  @MainActor static func shown(_ session: OpaquePointer) -> CGDirectDisplayID {
    var text = [CChar](repeating: 0, count: 256)
    live_showing(session, &text)
    let wanted = String(cString: text)
    return NSScreen.screens.map(\.displayID).first { !wanted.isEmpty && id($0) == wanted } ?? CGMainDisplayID()
  }
}
