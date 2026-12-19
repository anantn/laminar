import UIKit

// Use real timer deadlines so the hold exercises heartbeats and the host watchdog.
extension TouchInput {
  func replayWindows() async throws {
    guard let s = surface, s.link.address == "127.0.0.1:49895" else { return }
    func wait(_ ms: Int) async throws { try await Task.sleep(for: .milliseconds(ms)) }
    func log(_ name: String) {
      FileHandle.standardError.write(Data("WIN6 \(CACurrentMediaTime()) \(name)\n".utf8))
    }
    func pixel(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
      CGPoint(x: s.bounds.width * (0.5 + (x / 1919 - 0.5) * CGFloat(s.scale.x)),
              y: s.bounds.height * (0.5 + (y / 1079 - 0.5) * CGFloat(s.scale.y)))
    }
    func sample(_ value: Gestures.Sample) { feed(value, at: CACurrentMediaTime()) }
    func drag(_ pad: Bool, _ from: CGFloat, _ to: CGFloat, _ y: CGFloat, _ steps: Int,
              pause: Bool = false) async throws {
      log("drag pad=\(pad) y=\(y) steps=\(steps)")
      s.link.direct = !pad
      select(s)
      if pad { s.position(pixel(from,y)) }
      func pos(_ x: CGFloat) -> CGPoint {
        pad ? CGPoint(x: 80 + (x-from)/2, y: 150) : pixel(x,y)
      }
      sample(.begin([pos(from)]))
      if pad { try await wait(410) }
      for i in 1...steps {
        try await wait(steps == 1 ? 12 : 17)
        sample(.move([pos(from + (to-from)*CGFloat(i)/CGFloat(steps))]))
        if pause && i == steps/2 { try await wait(2600) }
      }
      sample(.end)
      try await wait(270)
    }
    func tap(_ x: CGFloat, _ label: String) async throws {
      log(label)
      sample(.begin([pixel(x,440)]))
      try await wait(30)
      sample(.end)
      try await wait(680)
    }
    try await wait(1350)
    for pad in [false,true] {
      for n in [24,1] {
        try await drag(pad,450,850,165,n)
        try await drag(pad,450,850,320,n,pause:pad && n == 24)
      }
    }
    try await drag(false,1530,1010,890,32)
    try await tap(400,"minimize")
    try await tap(400,"restore")
    try await tap(650,"close")
    log("pointer only")
    for i in 0..<100 {
      s.position(pixel(400+CGFloat(i)*6,100))
      try await wait(17)
    }
    try await wait(1100)
    log("complete")
    s.link.desired = false
    s.link.stop(drain:false)
  }
}
