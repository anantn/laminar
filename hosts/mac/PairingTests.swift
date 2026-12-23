// Build with Live.h and the live library. Pairs over loopback
// the way the Mac host does, with nothing on screen and no saved credentials.
import AppKit

private final class Card: @unchecked Sendable {
  static let shared = Card()
  private let lock = NSLock()
  private var seen: [(event: Int32, text: String, seconds: UInt32)] = []
  func add(_ event: Int32, _ text: String, _ seconds: UInt32) -> Int32 {
    lock.withLock {
      seen.append((event, text, seconds))
      return 1
    }
  }
  func clear() { lock.withLock { seen = [] } }
  func count(_ event: Int32) -> Int { lock.withLock { seen.filter { $0.event == event }.count } }
  func last(_ event: Int32) -> (event: Int32, text: String, seconds: UInt32)? {
    lock.withLock { seen.last { $0.event == event } }
  }
}

/// A host on a port of its own that pairs like Host.swift: never automatic.
private final class TestHost: @unchecked Sendable {
  let address: String
  private let live = live_new(1)!
  private let done = DispatchSemaphore(value: 0)
  private let lock = NSLock()
  private var stopped = false
  var over: Bool { lock.withLock { stopped } }

  /// What the last viewer's desktop came to: pixels, and pixels per point.
  private var last: [UInt32] = []
  func desktop() -> [UInt32] { lock.withLock { last } }

  init(port: Int, scale: Int32 = 1) {
    address = "127.0.0.1:\(port)"
    _ = live_desktop_scale(live, scale)
    live_pairing(live, { event, text, seconds in Card.shared.add(event, String(cString: text!), seconds) }, 0)
    Thread.detachNewThread { [self] in
      var s = PairingTests.settings()
      while !over { 
        if live_open(live, address, "", "", "", &s) < 0 { usleep(1000); continue }
        lock.withLock { last = [s.width, s.height, s.scale] }
        live_close(live)
      }
      done.signal()
    }
    usleep(200_000)
  }
  /// One dial by a viewer that was never paired.
  func pairs(_ code: String, _ width: UInt32 = 320, _ height: UInt32 = 240, scale: UInt32 = 1, prefers: Int32 = 1) -> Bool {
    let viewer = live_new(0)!
    defer { live_free(viewer) }
    var s = PairingTests.settings()
    (s.width, s.height, s.scale) = (width, height, scale)
    _ = live_desktop_scale(viewer, prefers)
    let paired = live_open(viewer, address, code, "", "", &s) >= 0 && s.length > 0
    // The host is a moment later, and gives up on a viewer that has left.
    let until = Date() + 5
    while paired && desktop().isEmpty && Date() < until { usleep(10_000) }
    live_close(viewer)
    return paired
  }
  /// The code this Mac shows after a knock.
  func code() -> String {
    _ = live_knock(address)
    let until = Date() + 5
    while Card.shared.count(1) == 0 {
      precondition(Date() < until, "no code after a knock")
      usleep(10_000)
    }
    return Card.shared.last(1)!.text
  }
}

@main struct PairingTests {
  static func settings() -> Settings {
    var s = Settings()
    (s.width, s.height, s.scale) = (320, 240, 1)
    return s
  }
  static func main() {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    setenv("LAMINAR_PAIRING_LEDGER", folder.appendingPathComponent("guesses.json").path, 1)
    defer { try? FileManager.default.removeItem(at: folder) }

    // The code alone pairs: no six words on a direct connection.
    let port = 49000 + Int(getpid()) % 500
    let plain = TestHost(port: port)
    precondition(plain.pairs(plain.code()))
    precondition(Card.shared.count(2) == 0)

    // Text at 2x, once: a phone asks in points and prefers 2x, a Mac asks in
    // pixels and says they are dense. Each new viewer needs a new code.
    var got: [UInt32] = []
    func desktop(_ n: Int, host scale: Int32, _ w: UInt32, _ h: UInt32, _ dense: UInt32, _ prefers: Int32) -> [UInt32] {
      Card.shared.clear()
      let host = TestHost(port: port + 1000 + n, scale: scale)
      precondition(host.pairs(host.code(), w, h, scale: dense, prefers: prefers))
      got = host.desktop()
      return got
    }
    precondition(desktop(0, host: 2, 1152, 768, 1, 2) == [2304, 1536, 2], "phone \(got)")
    precondition(desktop(1, host: 2, 3024, 1964, 2, 1) == [3024, 1964, 2], "Mac \(got)")
    precondition(desktop(2, host: 2, 2560, 1440, 1, 1) == [2560, 1440, 1], "a plain screen \(got)")
    precondition(desktop(3, host: 1, 1152, 768, 1, 2) == [1152, 768, 1], "a host that can't \(got)")

    // Wrong codes: each one doubles the wait, the fifth locks for 30 seconds
    // and takes the code away. Meanwhile even the right code is refused.
    Card.shared.clear()
    let guessed = TestHost(port: port + 500)
    let right = guessed.code()
    let wrong = right == "00000000" ? "00000001" : "00000000"
    for n in 0..<5 {
      precondition(!guessed.pairs(wrong))
      precondition(Card.shared.count(3) == (n == 4 ? 1 : 0), "locked after \(n + 1)")
      precondition(!guessed.pairs(right), "no wait after \(n + 1)")
      if n < 4 { usleep(UInt32((1 << n) * 1_000_000 + 1_100_000)) }
    }
    precondition(Card.shared.last(3)!.seconds == 30)
    precondition(Card.shared.count(1) == 1, "a new code while locked")
    let saved = try! JSONSerialization.jsonObject(
      with: Data(contentsOf: folder.appendingPathComponent("guesses.json"))) as! [String: Any]
    precondition((saved["local"] as! [String: Any])["wrong"] as! Int == 5)
    print("Pairing: the code alone is enough, and wrong codes wait and lock")
    exit(0)
  }
}
