import CoreGraphics
import Foundation

struct RemotePad {
  private static let slow = 0.15    // View widths per second for fine moves.
  private static let fast = 3.0     // View widths per second for a swipe.
  private static let fine = 0.15    // Desktop widths per slow slide across the pad.
  private static let swipe = 1.1    // Desktop widths per fast swipe.
  private static let window = 0.035 // Seconds to smooth out uneven delivery.
  private static let pause = 0.1    // Seconds without motion before starting slow again.
  private static let slop = 0.04    // View widths a press can shift the thumb.
  static let hold = 0.4             // Seconds for a right-click.

  enum Effect: Equatable {
    case down(UInt16), up(UInt16), move(CGPoint)
  }
  private enum Press {
    case idle, pending(Double, CGPoint), dragging
  }
  private var press = Press.idle
  private var last: Double?
  private var speed = 0.0
  private var rest = CGPoint.zero

  /// Letting go now would right-click.
  func ready(at time: Double) -> Bool {
    if case .pending(let start, _) = press { return time >= start + Self.hold }
    return false
  }

  static func gain(_ speed: Double) -> Double {
    if speed <= slow { return fine }
    if speed >= fast { return swipe }
    let t = log(speed / slow) / log(fast / slow)
    return fine + (swipe - fine) * t * t * (3 - 2 * t)
  }

  mutating func button(_ down: Bool, at time: Double) -> [Effect] {
    if down {
      if case .idle = press { press = .pending(time, .zero) }
      return []
    }
    defer { press = .idle }
    switch press {
    case .idle: return []
    case .dragging: return [.up(0)]
    case .pending:
      let key: UInt16 = ready(at: time) ? 1 : 0
      return [.down(key), .up(key)]
    }
  }

  mutating func slide(_ delta: CGPoint, at time: Double, view: CGFloat, desktop: Int) -> [Effect] {
    guard view > 0 else { return [] }
    var d = CGPoint(x: delta.x / view, y: delta.y / view)
    if let last, time > last {
      let dt = time - last
      if dt >= Self.pause { speed = 0 }
      else { speed += (hypot(d.x, d.y) / dt - speed) * (1 - exp(-dt / Self.window)) }
    }
    last = time

    var effects: [Effect] = []
    if case .pending(let start, let offset) = press {
      let p = CGPoint(x: offset.x + d.x, y: offset.y + d.y)
      let distance = hypot(p.x, p.y)
      guard distance > Self.slop else {
        press = .pending(start, p)
        return []
      }
      press = .dragging
      effects.append(.down(0))
      // Only the part outside the slop moves the pointer.
      let excess = 1 - Self.slop / distance
      d = CGPoint(x: p.x * excess, y: p.y * excess)
    }
    let scale = CGFloat(desktop) * Self.gain(speed)
    rest.x += d.x * scale
    rest.y += d.y * scale
    let step = CGPoint(x: rest.x.rounded(.toNearestOrEven), y: rest.y.rounded(.toNearestOrEven))
    rest.x -= step.x
    rest.y -= step.y
    if step != .zero { effects.append(.move(step)) }
    return effects
  }

  // The pan can end before the clickpad reports button up.
  mutating func lift() {
    last = nil
    speed = 0
    rest = .zero
  }

  mutating func cancel() -> [Effect] {
    defer { self = RemotePad() }
    if case .dragging = press { return [.up(0)] }
    return []
  }
}
