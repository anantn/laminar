// swiftc -parse-as-library clients/apple/RemotePad.swift clients/apple/RemotePadTests.swift -o target/ci/remote-pad
import CoreGraphics
import Foundation

@main struct RemotePadTests {
  static func travel(_ widths: Double, in seconds: Double, steps: Int, view: CGFloat = 1920, desktop: Int = 1920) -> CGFloat {
    var pad = RemotePad()
    var total = 0.0
    for i in 0...steps {
      let dx = i == 0 ? 0 : view * widths / Double(steps)
      let time = seconds * Double(i) / Double(steps)
      for effect in pad.slide(CGPoint(x: dx, y: 0), at: time, view: view, desktop: desktop) {
        guard case .move(let p) = effect else { preconditionFailure("button during slide") }
        precondition(p.x == p.x.rounded() && p.y == 0 && p.x != 0)
        total += p.x
      }
    }
    return total
  }

  static func main() {
    for n in [1, 5, 30, 60, 120, 1000] {
      precondition(abs(travel(0.1, in: 1, steps: n) - 1920 * 0.015) <= 1)
    }
    for n in [6, 12, 24, 48] {
      let swipe = travel(1, in: 0.2, steps: n)
      precondition(abs(swipe / 1920 - 1) <= 0.12, "swipe moved \(swipe)")
    }
    let normal = travel(0.5, in: 0.4, steps: 32)
    let wide = travel(0.5, in: 0.4, steps: 32, desktop: 3840)
    precondition(abs(normal - wide / 2) <= 1)
    precondition(travel(0.5, in: 0.4, steps: 32, view: 960) == normal)
    precondition(RemotePad.gain(0.15) == 0.15 && RemotePad.gain(3) == 1.1)
    var previous = 0.0
    for i in 0...500 {
      let gain = RemotePad.gain(Double(i) / 100)
      precondition(gain >= previous && gain <= 1.1)
      previous = gain
    }

    var pad = RemotePad()
    func slide(_ x: CGFloat, _ y: CGFloat, _ time: Double) -> [RemotePad.Effect] {
      pad.slide(CGPoint(x: x, y: y), at: time, view: 1000, desktop: 1000)
    }
    let small = RemotePad.Effect.move(CGPoint(x: 3, y: -3))
    precondition(slide(20, -20, 0) == [small])
    guard case .move(let fast) = slide(100, 0, 0.01).first else { preconditionFailure() }
    precondition(fast.x > 90)
    precondition(slide(20, -20, 0.5) == [small])
    pad.lift()
    precondition(slide(3, -3, 0.51).isEmpty)
    pad.lift()
    precondition(slide(3, -3, 0.52).isEmpty)
    precondition(pad.cancel().isEmpty)
    precondition(slide(3, -3, 0.53).isEmpty)
    precondition(pad.cancel().isEmpty)

    // One late sample leaves only 1 ms for the next one.
    for time in [0.6, 0.61, 0.62, 0.63, 0.64, 0.659] { _ = slide(10, 0, time) }
    guard case .move(let next) = slide(10, 0, 0.66).first else { preconditionFailure() }
    precondition(next.x < 10)
    pad.lift()
    precondition(slide(20, -20, 0.67) == [small])

    let left: [RemotePad.Effect] = [.down(0), .up(0)]
    let right: [RemotePad.Effect] = [.down(1), .up(1)]
    precondition(pad.button(true, at: 1).isEmpty)
    precondition(slide(30, 0, 1.01).isEmpty)
    precondition(slide(-60, 0, 1.02).isEmpty)
    precondition(pad.button(false, at: 1.05) == left)
    precondition(pad.button(true, at: 1.1).isEmpty)
    precondition(pad.button(false, at: 1.15) == left)
    precondition(pad.button(true, at: 2).isEmpty)
    precondition(slide(0, 40, 2.2).isEmpty)
    pad.lift()
    precondition(!pad.ready(at: 2.39) && pad.ready(at: 2.4))
    precondition(pad.button(false, at: 2.4) == right && !pad.ready(at: 2.5))
    precondition(pad.button(true, at: 3).isEmpty)
    precondition(pad.button(false, at: 3.399) == left)
    precondition(pad.button(true, at: 3.4).isEmpty)
    precondition(pad.button(false, at: 3.99) == right)

    for (start, delay) in [(4.0, 0.05), (5.0, 0.6)] {
      precondition(pad.button(true, at: start).isEmpty)
      precondition(slide(36, -48, start + delay) == [.down(0), .move(CGPoint(x: 2, y: -2))])
      precondition(!pad.ready(at: start + 1))
      precondition(slide(20, -20, start + 0.8) == [small])
      pad.lift()
      precondition(pad.button(false, at: start + 0.9) == [.up(0)])
    }
    precondition(pad.cancel().isEmpty)
    precondition(pad.button(true, at: 6).isEmpty)
    precondition(pad.cancel().isEmpty)
    precondition(pad.button(false, at: 7).isEmpty)
    precondition(pad.button(true, at: 8).isEmpty)
    precondition(slide(30, 0, 8.1).isEmpty)
    precondition(slide(0, 30, 8.2).first == .down(0))
    precondition(pad.cancel() == [.up(0)])
    precondition(pad.cancel().isEmpty)
    precondition(pad.button(false, at: 9).isEmpty)
    print("Siri Remote: all checks passed")
  }
}
