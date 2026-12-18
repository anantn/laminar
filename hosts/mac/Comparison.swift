import AppKit
import WebKit

// Both modes run the same isolated workload. All motion, including the
// notebook drag, is drawn by the page. No focus, HID events or AX needed.
extension Pages {
  static func comparisonScreen() throws -> NSScreen {
    let id = CGMainDisplayID()
    guard let screen = NSScreen.screens.first(where: { $0.displayID == id }),
      let mode = CGDisplayCopyDisplayMode(id),
      mode.pixelWidth == 1920, mode.pixelHeight == 1080,
      screen.frame.size == CGSize(width: 1920, height: 1080), screen.backingScaleFactor == 1
    else {
      print("Comparison requires the main display at 1920×1080, 1×.")
      throw CocoaError(.featureUnsupported)
    }
    return screen
  }

  func compare(seconds: Int) async throws {
    let screen = try Self.comparisonScreen()
    let activity = ProcessInfo.processInfo.beginActivity(
      options: [.userInitiated, .idleDisplaySleepDisabled], reason: "Display comparison")
    defer { ProcessInfo.processInfo.endActivity(activity) }
    window.level = .statusBar
    window.setFrame(screen.frame, display: true)
    window.orderFrontRegardless()
    defer { window.orderOut(nil) }
    try await Task.sleep(for: .seconds(1))
    guard !web.isLoading,
      try await web.evaluateJavaScript(
        "typeof render === 'function' && innerWidth === 1920 && innerHeight === 1080") as? Bool
        == true
    else { throw CocoaError(.fileReadCorruptFile) }

    // Exclude the initial window paint from idle traffic.
    _ = try await web.callAsyncJavaScript(
      "await render({scene: 'idle', tick: 0, ms: 0})", arguments: [:], in: nil, contentWorld: .page)
    try await Task.sleep(for: .seconds(2))
    let phases = ["idle", "scroll-doc", "typing", "window-move", "fullscreen-video"]
    let epoch = CACurrentMediaTime()
    var draws = 0
    for (i, name) in phases.enumerated() {
      let start = epoch + Double(i * seconds)
      let hz = [2, 60, 8, 60, 30][i]
      var lastTick = -1
      print("phase,\(name),\(CACurrentMediaTime()),\(draws)")
      draws = 0
      while true {
        let t = CACurrentMediaTime() - start
        if t >= Double(seconds) { break }
        let tick = Int(t * Double(hz))
        if tick <= lastTick {
          let wait = Double(lastTick + 1) / Double(hz) - t
          try await Task.sleep(for: .seconds(max(0.001, wait)))
          continue
        }
        if tick / hz != lastTick / hz || lastTick < 0 {
          guard try Self.comparisonScreen() == screen, window.frame == screen.frame,
            window.occlusionState.contains(.visible)
          else { throw CocoaError(.featureUnsupported) }
        }
        lastTick = tick
        var jpeg = ""
        if name == "fullscreen-video" {
          let item = index[(tick * 2) % index.count]
          let pos = Int(item["pos"]!)!
          jpeg = reel[pos..<(pos + Int(item["size"]!)!)].base64EncodedString()
        }
        // Loop before scrollTop saturates. Keep typing continuous at 8 chars/s.
        let ms = (tick * 1000 / hz) % 30_000
        _ = try await web.callAsyncJavaScript(
          "await render({scene, tick, ms, jpeg})",
          arguments: ["scene": name, "tick": i == 0 ? tick * 6 : tick, "ms": ms, "jpeg": jpeg],
          in: nil, contentWorld: .page)
        draws += 1
      }
      guard draws > 0 else { throw CocoaError(.featureUnsupported) }
    }
    print("phase,end,\(CACurrentMediaTime()),\(draws)")
    // Leave the last image up through the next counter sample.
    try await Task.sleep(for: .seconds(1.5))
  }
}
