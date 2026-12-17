import CoreGraphics
import Foundation

private extension XY {
  init(_ p: SIMD2<Float>) { self.init(x: p.x, y: p.y) }
  var vector: SIMD2<Float> { SIMD2(x, y) }
}

extension ViewTransform {
  var x: Float { focus.x }
  var y: Float { focus.y }
  var center: SIMD2<Float> { focus.vector }
  var scale: SIMD2<Float> { live_scale(self).vector }
  mutating func resize(ratio: Float) -> Bool { live_resize(&self, ratio) }
  func remote(_ unit: SIMD2<Float>) -> SIMD2<Float> { live_remote(self, XY(unit)).vector }
  func touch(_ unit: SIMD2<Float>, size: CGSize) -> SIMD2<Float>? {
    var point = XY(unit)
    let extent = XY(x: Float(size.width), y: Float(size.height))
    return live_touch(self, &point, extent) ? point.vector : nil
  }
  mutating func pan(to point: SIMD2<Float>) { live_pan(&self, XY(point)) }
  mutating func pinch(by factor: Float, at point: SIMD2<Float>, anchor: SIMD2<Float>) {
    live_pinch(&self, factor, XY(point), XY(anchor))
  }
  mutating func reset() { live_view_reset(&self) }
  mutating func follow(_ p: SIMD2<Float>) { live_follow(&self, XY(p)) }
}

/// When a moving picture is drawn, in seconds.
struct Spacing {
  private(set) var due = 0.0
  private var last = 0.0
  /// `interval` is the time between this capture and the one drawn last.
  mutating func arrived(_ now: Double, interval: Double) {
    due = now
    guard (0.012...0.055).contains(interval) else { return }
    let period = min(interval, 1.0 / 30)
    // After a late picture, each next one comes 1 ms sooner.
    due = max(now, min(last + period - 0.001, now + period / 2))
  }
  /// A picture is drawn when it was due, however long that took. Counting from
  /// the end would make every picture as late as the latest one.
  mutating func drawn() { last = due }
}

/// Pictures handed to macOS or iOS that aren't on the glass yet, by when each was.
struct Flying {
  /// The system doesn't always say that a picture was shown: a virtual Mac kept the
  /// next one waiting for 26 s. The longest wait on a real Mac was 0.8 s.
  static let patience = 0.5
  private var since: [Int: Double] = [:]
  private var next = 0
  mutating func left(_ now: Double) -> Int {
    next += 1
    since[next] = now
    return next
  }
  mutating func landed(_ picture: Int) { since[picture] = nil }
  mutating func count(_ now: Double, seen: Bool) -> Int {
    if seen { since = since.filter { now - $0.value < Self.patience } }
    return since.count
  }
}
