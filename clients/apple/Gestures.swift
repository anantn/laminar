import CoreGraphics
import Foundation

// Points are in the input panel's coordinates. Only the adapter knows about
// UIKit, letterboxing, the predicted cursor or transport sequence numbers.
final class Gestures {
  /// The ring already checks the window edge. Where the picture reaches it,
  /// reserve only its outer 10 points. Allow jitter until the ring's 8 pt pull.
  static func mayPull(from start: CGPoint, to p: CGPoint, in size: CGSize) -> Bool {
    if CGRect(origin: .zero, size: size).contains(start), min(start.x, size.width - start.x) > 10 { return false }
    let dy = abs(p.y - start.y)
    return dy < 8 || dy <= abs(p.x - start.x)
  }

  enum Sample {
    case begin([CGPoint])
    case move([CGPoint])
    case end, cancel, tick, interruptMomentum
  }
  private let state = live_gestures()!
  deinit { live_gestures_free(state) }
  func nextTick(after time: Double) -> Double? {
    let tick = live_gesture_tick(state, time)
    return tick < 0 ? nil : tick
  }

  func feed(_ sample: Sample, at time: Double, direct: Bool) -> [GestureEffect] {
    let kind: Int32
    var points: [CGPoint] = []
    switch sample {
    case .begin(let p): kind = 0; points = p
    case .move(let p): kind = 1; points = p
    case .end: kind = 2
    case .cancel: kind = 3
    case .tick: kind = 4
    case .interruptMomentum: kind = 5
    }
    let input = points.map { TouchPoint(x: $0.x, y: $0.y) }
    var count = 0
    let result = live_gesture_feed(state, kind, input, input.count, time, direct, &count)
    return Array(UnsafeBufferPointer(start: result, count: count))
  }
}
