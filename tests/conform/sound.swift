// The macOS half of sound.cpp: a generated tone through the host's own sound
// buffer and the real transport to a viewer, while "pictures" hold the host's
// loop up. Built in one file with HostAudio.swift by sound-busy-mac.sh. It
// plays nothing, and captures neither the screen nor the computer's sound.
let flags = CommandLine.arguments

func note(_ items: Any...) {}  // the host's log
final class InputSwitch {  // leaves this Mac's default input alone
  func follow(_ wanted: Bool) {}
  func end() {}
}

extension HostAudio {
  func feed(_ pcm: [Float]) { enqueue(pcm) }  // where ScreenCaptureKit's sound arrives
}

@main struct SoundTest {
  nonisolated(unsafe) static var finished = false, up = false, start = 0.0, longest = 0.0
  static let audio = HostAudio(), length = 1400
  static func seconds() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
  static func fail(_ why: String) -> Never { print("FAIL:", why); exit(1) }

  static func host(_ address: String, _ steady: Double, _ spike: Double) {
    let l = live_new(1)!
    live_pairing(l, nil, 1)
    var s = Settings()
    guard live_open(l, address, "12345678", "", "", &s) > 0 else { fail("host") }
    up = true
    var slow = seconds() + 2, turn = seconds()
    while !finished && live_step(l) >= 0 {  // the session loop: step, sound, picture
      audio.pump(l)
      if start > 0 && seconds() > start + 3 { longest = max(longest, seconds() - turn) }
      turn = seconds()
      var picture = steady
      if spike > 0 && seconds() > slow { (picture, slow) = (spike, slow + 2) }
      Thread.sleep(forTimeInterval: max(picture, 0.0005))
    }
    live_free(l)
  }
  // 440 Hz, four times louder for 30 ms twice a second to time its arrival.
  static func play() {
    for i in 0..<length {
      let wait = start + Double(i) * 0.01 - seconds()
      if wait > 0 { Thread.sleep(forTimeInterval: wait) }
      let level: Float = i % 50 < 3 ? 0.4 : 0.1
      audio.feed((0..<960).map { level * sin(Float((i * 480 + $0 / 2) % 1200) * 2 * .pi * 440 / 48000) })
    }
  }

  static func main() {
    setvbuf(stdout, nil, _IOLBF, 0)
    let given = flags.dropFirst().compactMap(Double.init).map { $0 / 1e3 }
    let (steady, spike) = given.count == 2 ? (given[0], given[1]) : (0.045, 0.15)
    let address = "127.0.0.1:49897"
    Thread.detachNewThread { host(address, steady, spike) }
    let v = live_new(0)!
    live_pairing(v, nil, 1)
    Thread.sleep(forTimeInterval: 0.3)
    var s = Settings()
    (s.width, s.height, s.scale) = (320, 240, 1)
    guard live_open(v, address, "12345678", "", "", &s) > 0 else { fail("viewer") }
    _ = live_audio_route(v, 1)
    let settled = seconds() + 1
    while !up || seconds() < settled { live_step(v); usleep(1000) }
    start = seconds()
    Thread.detachNewThread { play() }

    // Judge from the third second on, once the viewer's buffer has settled.
    var delays = [Double](), blocks = 0, silent = 0, was = false, next = start
    var now = AudioStamp(), first = AudioStamp(), pcm = [Float](repeating: 0, count: 960)
    while next < start + Double(length) * 0.01 {
      usleep(500)
      guard live_step(v) >= 0 else { fail("viewer lost") }
      if seconds() < next { continue }
      for i in 0..<960 { pcm[i] = 0 }
      live_render(v, &pcm, &now)
      let at = next - start, peak = pcm.map(abs).max()!, loud = peak > 0.25
      next += 0.01
      if at > 3 {
        if first.decoded == 0 { first = now }
        blocks += 1
        silent += peak < 0.04 ? 1 : 0
        if loud && !was { delays.append(at.truncatingRemainder(dividingBy: 0.5) * 1e3) }
      }
      was = loud
    }
    finished = true
    guard !delays.isEmpty else { fail("no sound") }
    delays.sort()
    let expected = (length - 300) / 50, filled = now.concealed - first.concealed
    print(
      String(
        format: "pictures %.0f ms, one in two seconds %.0f ms: %d packets of %d, %d filled in, %d of %d blocks silent, %d of %d marks, delay %.0f ms (longest %.0f), longest turn %.0f ms",
        steady * 1e3, spike * 1e3, now.decoded - first.decoded, blocks / 2, filled, silent, blocks, delays.count, expected,
        delays[delays.count / 2], delays.last!, longest * 1e3))
    // The limits of sound.cpp: a pause over 100 ms is heard once.
    let pauses = spike > 0 && spike + steady > 0.1 ? (length - 300) / 200 + 1 : 0
    let pass =
      Int(now.decoded - first.decoded) >= blocks / 2 - 5 - 4 * pauses && filled <= blocks / 100
      && silent <= blocks / 100 + 11 * pauses && delays.count >= expected - 1 - pauses
    // A turn longer than the script asked for is this computer's doing.
    let held = !pass && longest > 0.1 && longest > max(steady, spike) + 0.03
    print(pass ? "PASS" : held ? "NOT JUDGED: this computer held the loop up itself, run again" : "FAIL")
    exit(pass ? 0 : held ? 2 : 1)
  }
}
