import CoreGraphics
import Foundation

// Describe the golden traces with named effects. The adapter consumes the C records directly.
@main struct GestureTests {
  enum Effect: Equatable {
    case absolute(CGPoint)
    case relative(CGPoint)
    case click(UInt16)
    case down(UInt16)
    case up(UInt16)
    case scroll(CGPoint, phase: Int32, momentum: Int32)
    case pinch(CGPoint, CGPoint, CGFloat)
    case toggleFit, armed, keyboard
  }
  static func describe(_ e: GestureEffect) -> Effect {
    let p = CGPoint(x: e.point.x, y: e.point.y)
    switch e.kind {
    case 1: return .relative(p)
    case 2: return .click(e.button)
    case 3: return .scroll(p, phase: e.phase, momentum: e.momentum)
    case 6: return .down(e.button)
    case 7: return .up(e.button)
    case 8: return .absolute(p)
    case 9: return .pinch(CGPoint(x: e.from.x, y: e.from.y), p, e.factor)
    case 10: return .toggleFit
    case 11: return .armed
    case 12: return .keyboard
    default: preconditionFailure("Unknown gesture effect")
    }
  }

  typealias Trace = [(Double, Gestures.Sample)]
  static func main() {
    for left in [true, false] {
      func pull(_ inset: CGFloat, _ dx: CGFloat, _ dy: CGFloat) -> Bool {
        let start = CGPoint(x: left ? inset : 402 - inset, y: 300)
        let at = CGPoint(x: start.x + (left ? dx : -dx), y: start.y + dy)
        return Gestures.mayPull(from: start, to: at, in: CGSize(width: 402, height: 768))
      }
      precondition(pull(0, 8, 0) && pull(10, 30, 10) && pull(4, 1, -3))
      precondition(!pull(11, 80, 0) && !pull(20, 40, 1))
      precondition(!pull(0, 0, 12) && !pull(4, 8, -10) && !pull(9, 20, 27))
      precondition(pull(-17, 10, 0)) // On the black beside the picture.
    }
    print("PASS quick menu from either edge")
    let p = CGPoint(x: 100, y: 100)
    let q = CGPoint(x: 120, y: 100)
    let one = [p]
    let two = [CGPoint(x: 80, y: 100), q]
    let shifted = [p, CGPoint(x: 140, y: 100)]
    let dx = CGPoint(x: 40, y: 0)
    func check(_ name: String, _ direct: Bool, _ trace: Trace, _ golden: [Effect]) {
      let g = Gestures()
      let actual = trace.flatMap { g.feed($0.1, at: $0.0, direct: direct) }.map(describe)
      precondition(actual == golden, "\(name) got \(actual) expected \(golden)")
      print("PASS", name, actual)
    }
    let tap: Trace = [(0, .begin(one)), (0.05, .end)]
    let slide: Trace = [(0, .begin(one)), (0.02, .move([q])), (0.08, .end)]
    check(
      "jitter", true, [(0, .begin(one)), (0.1, .move([CGPoint(x: 106, y: 100)])), (0.2, .end)],
      [.absolute(p), .click(0)])
    check(
      "triple snap", true,
      tap + [(0.1, .begin([q])), (0.2, .end), (0.28, .begin([q])), (0.33, .end)],
      Array(repeating: [.absolute(p), .click(0)], count: 3).flatMap { $0 })
    check(
      "snap timeout", true, tap + [(0.4, .begin([q])), (0.45, .end)],
      [.absolute(p), .click(0), .absolute(q), .click(0)])
    check(
      "hold", true, [(0, .begin(one)), (0.39, .tick), (0.5, .end)],
      [.armed, .absolute(p), .click(1)])
    let held: Trace = [(0, .begin(one)), (0.39, .tick), (0.42, .move([q]))]
    check("touch hold slide", true, held + [(0.5, .end)], [.armed, .absolute(p), .down(0), .absolute(q), .up(0)])
    check(
      "cancel", true, held + [(0.5, .cancel), (0.6, .end)],
      [.armed, .absolute(p), .down(0), .absolute(q), .up(0)])
    check("unarmed slide", false, slide + [(1, .tick)], [.relative(dx)])
    check(
      "expired tap", false, tap + [(0.71, .begin(one)), (0.75, .move([q])), (0.8, .end)],
      [.click(0), .relative(dx)])
    check(
      "tap and a half", false, tap + [(0.2, .begin(one)), (0.25, .move([q])), (0.3, .end)],
      [.click(0), .down(0), .relative(dx), .up(0)])
    check(
      "hold slide heartbeat", false,
      [
        (0, .begin(one)), (0.4, .move([q])), (0.91, .tick), (1.42, .tick),
        (1.6, .end), (2.3, .tick),
      ], [.down(0), .relative(dx), .relative(.zero), .relative(.zero), .up(0)])
    check(
      "right drag", false, [(0, .begin(two)), (0.4, .move(shifted)), (0.5, .end)],
      [.down(1), .relative(dx), .up(1)])
    check(
      "right tap", true, [(0, .begin(two)), (0.1, .end), (0.42, .tick)], [.absolute(p), .click(1)])
    check("keyboard", false, [(0, .begin(two + [p])), (0.15, .end)], [.keyboard])
    check("middle", false, [(0, .begin(two + [p])), (0.5, .end)], [.click(2)])
    check(
      "fit", true,
      [(0, .begin(two)), (0.1, .end), (0.3, .begin(one)), (0.31, .begin(two)), (0.38, .end)],
      [.toggleFit])
    check(
      "pinch and centroid pan", true,
      [
        (0, .begin(two)), (0.1, .move([CGPoint(x: 80, y: 100), CGPoint(x: 160, y: 100)])),
        (0.2, .end),
      ],
      [.pinch(p, q, 2)])
    let scroll: Trace = [
      (0, .begin(two)), (0.01, .move([CGPoint(x: 100, y: 106), CGPoint(x: 140, y: 106)])),
    ]
    let begin: [Effect] = [
      .scroll(.zero, phase: 1, momentum: 0),
      .scroll(CGPoint(x: 20, y: 0), phase: 2, momentum: 0), .scroll(.zero, phase: 4, momentum: 0),
    ]
    check("cancel scroll", false, scroll + [(0.03, .cancel), (0.05, .tick)], begin)
    check(
      "coast and brake", false, scroll + [(0.03, .end), (0.04, .begin(one)), (0.06, .end)],
      begin + [
        .scroll(CGPoint(x: 20 / 1.2, y: 0), phase: 0, momentum: 1),
        .scroll(.zero, phase: 0, momentum: 3), .click(0),
      ])
    let g = Gestures()
    _ = g.feed(.begin(one), at: 0, direct: true)
    _ = g.feed(.tick, at: 0.39, direct: true)
    _ = g.feed(.move([q]), at: 0.4, direct: true)
    precondition(g.nextTick(after: 0.4) == 0.9)
    precondition(g.feed(.tick, at: 0.5, direct: false).map(describe) == [.up(0)])
    precondition(g.nextTick(after: 0.5) == nil)
    print("PASS mode change releases and stops heartbeat")
    check("cancel pending right", false, [(0, .begin(two)), (0.1, .end), (0.5, .cancel)], [])
    check(
      "brake on control", false,
      scroll + [(0.03, .end), (0.04, .interruptMomentum), (0.05, .tick)],
      begin + [
        .scroll(CGPoint(x: 20 / 1.2, y: 0), phase: 0, momentum: 1),
        .scroll(.zero, phase: 0, momentum: 3),
      ])
    var v = live_view()
    v.pinch(by: 2, at: v.center, anchor: v.center)
    v.follow(SIMD2(0.8, 0.5))
    // A far jump is held at the edge of what the pointer may reach (viewport.rs).
    precondition(abs(v.x - (0.8 - 0.42 / 2)) < 1e-5 && v.y == 0.5)
    v.reset()
    precondition(v.center == SIMD2(repeating: 0.5) && v.zoom == 1)
    print("PASS follow and reset")
    // 30 a second. One comes 8 ms late, and the next ones soon stop waiting.
    var s = Spacing(), waits: [Double] = [], at = 1.0
    for i in 0..<30 {
      let now = at + (i == 5 ? 0.008 : 0)
      s.arrived(now, interval: i == 0 ? 0 : 1.0 / 30)
      waits.append(s.due - now)
      s.drawn()
      at += 1.0 / 30
    }
    precondition(waits[6] > 0.006 && waits[6] < 0.009, "\(waits)")
    precondition(waits[..<6].allSatisfy { $0 < 0.0005 } && waits[15] < 0.0005, "\(waits)")
    // Two that arrive together are drawn half a period apart.
    s.arrived(at, interval: 1.0 / 30); s.drawn()
    s.arrived(at + 0.001, interval: 1.0 / 30)
    precondition(abs(s.due - at - 0.001 - 1.0 / 60) < 1e-6)
    print("PASS spacing")
    // The next picture waits for the last, but not for ever, and a late word about
    // one that was given up doesn't count for another.
    var f = Flying()
    let a = f.left(1)
    precondition(f.count(1.4, seen: true) == 1 && f.count(9, seen: false) == 1)
    precondition(f.count(1.6, seen: true) == 0)
    let b = f.left(1.6)
    f.landed(a)
    precondition(f.count(1.7, seen: true) == 1)
    f.landed(b)
    precondition(f.count(1.7, seen: true) == 0)
    print("PASS pictures on their way")
  }
}
