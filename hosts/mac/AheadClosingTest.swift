// Lets go of the chip's comparison while it is still at work, thousands of times, as
// when a session ends or its size changes. AheadClosingTest TRIES
import CoreVideo
import Foundation
import Metal

@main struct AheadClosingTest {
  static func main() {
    setbuf(stdout, nil)
    let tries = Int(CommandLine.arguments.dropFirst().first ?? "") ?? 20_000
    let attributes = [
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary, kCVPixelBufferMetalCompatibilityKey: true,
    ] as CFDictionary
    let screens = (0..<2).map { _ in
      var screen: CVPixelBuffer?
      CVPixelBufferCreate(nil, 640, 384, kCVPixelFormatType_32BGRA, attributes, &screen)
      return screen!
    }
    var early = 0, wait = 100
    for n in 1...tries {
      var command: MTLCommandBuffer?
      autoreleasepool {
        let ahead = Ahead(640, 384)!
        _ = ahead.start(screens[0], 1_000_000_000, replaced: nil)
        let work = ahead.start(screens[1], 1_010_000_000, replaced: nil)!
        command = Unmanaged<AnyObject>.fromOpaque(work.command).takeUnretainedValue() as? MTLCommandBuffer
        // Right around the moment when the chip is done.
        usleep(UInt32(max(0, wait + n * 7 % 61 - 30)))
      }
      let done = command!.status == .completed
      if !done { early += 1 }
      wait = min(5000, max(0, wait + (done ? -3 : 3)))
      if n % 5000 == 0 { print("\(n) closed, \(early) before the chip was done, \(wait) µs") }
    }
    print("closed \(tries) while they worked: no crash")
  }
}
