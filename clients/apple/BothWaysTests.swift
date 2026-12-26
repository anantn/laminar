// Sound from the computer while an app there uses this microphone: a real
// session on this computer with a sweep in each direction, a stand-in for the
// speakers and for the microphone, and devices that take 0.12 s to open. No
// device is opened and nothing is played. Run with clients/apple/both-ways-test.sh.
import AVFoundation

func seconds() -> Double { ProcessInfo.processInfo.systemUptime }
/// Known sound: it never repeats within a second, so a lost or doubled piece shows.
func sweep(_ i: Int) -> Float {
  let t = Double(i % 48000) / 48000
  return Float(0.3 * sin(2 * .pi * (300 * t + 350 * t * t)))
}
/// Of the pieces of 20 ms that should sound, how many do.
func whole(_ x: [Float], _ from: Double, _ to: Double) -> Double {
  let a = Int(from * 50), b = min(Int(to * 50), x.count / 960)
  guard b > a else { return 0 }
  return Double((a..<b).count { i in x[i * 960..<i * 960 + 960].reduce(0) { $0 + $1 * $1 } > 960 * 0.01 }) / Double(b - a)
}

final class Session: @unchecked Sendable {
  let audio = ClientAudio()
  private let lock = NSLock()
  private var listens = false, sounds = false, ended = false
  func set(app: Bool? = nil, sound: Bool? = nil) { lock.withLock { if let app { listens = app }; if let sound { sounds = sound } } }
  /// What the speakers took and what the app on the computer recorded, from one start.
  private var heard = [Float](), voice = [Float](), start = 0.0
  func take() -> (heard: [Float], voice: [Float]) { lock.withLock { (heard, voice) } }
  var now: Double { seconds() - start }

  func begin(_ port: Int) {
    let address = "127.0.0.1:\(port)"
    Thread.detachNewThread { [self] in
      Thread.setThreadPriority(1)
      let far = live_new(1)!
      live_pairing(far, nil, 1)
      _ = live_microphone(far, 2)
      var settings = Settings()
      guard live_open(far, address, "12345678", "", "", &settings) > 0 else { fatalError("host open") }
      var due = seconds(), at = 0, block = [Float](repeating: 0, count: 960), mono = [Float](repeating: 0, count: 480), stamp = AudioStamp()
      while !lock.withLock({ ended }), live_step(far) >= 0 {
        let (app, sound) = lock.withLock { (listens, sounds) }
        _ = live_mic_use(far, app ? 1 : 0)
        while seconds() >= due {
          due += 0.01
          for i in 0..<480 { let v = sound ? sweep(at + i) : 0; (block[2 * i], block[2 * i + 1]) = (v, v) }
          at += 480
          _ = live_capture(far, block, 480)
          let got = live_render(far, &mono, &stamp) == 1
          lock.withLock { if start > 0 { voice += got ? mono : [Float](repeating: 0, count: 480) } }
        }
        usleep(500)
      }
      live_free(far)
    }
    usleep(200_000)  // the host's live_open returns once a viewer is there
    let ready = DispatchSemaphore(value: 0)
    Thread.detachNewThread { [self] in  // the app's session loop
      Thread.setThreadPriority(1)
      let viewer = live_new(0)!
      live_pairing(viewer, nil, 1)
      var settings = Settings()
      (settings.width, settings.height, settings.scale) = (1280, 720, 1)
      guard live_open(viewer, address, "12345678", "", "", &settings) > 0 else { fatalError("viewer open") }
      for _ in 0..<400 { _ = live_step(viewer); usleep(1000) }
      ready.signal()
      while !lock.withLock({ ended }), live_step(viewer) >= 0 { audio.pump(viewer); usleep(1000) }
      live_free(viewer)
    }
    ready.wait()
    lock.withLock { start = seconds() }
    Thread.detachNewThread { [self] in  // the devices
      Thread.setThreadPriority(1)
      let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
      let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 480)!
      out.frameLength = 480
      var due = seconds(), at = 0
      while !lock.withLock({ ended }) {
        due += 0.01
        usleep(UInt32(max(0, due - seconds()) * 1e6))
        for ch in 0..<2 { memset(out.floatChannelData![ch], 0, 1920) }
        audio.played(out)
        audio.hear((0..<480).map { sweep(at + $0) })
        at += 480
        lock.withLock { heard += UnsafeBufferPointer(start: out.floatChannelData![0], count: 480) }
      }
    }
  }
  func end() { lock.withLock { ended = true } }
}

@main struct BothWaysTests {
  static func main() {
    setvbuf(stdout, nil, _IOLBF, 0)
    let minutes = CommandLine.arguments.dropFirst().compactMap(Double.init).first ?? 0.5
    let phone = CommandLine.arguments.contains("--phone")
    ClientAudio.echoes = phone
    ClientAudio.openTakes = 0.12
    let s = Session(), audio = s.audio
    s.begin(ProcessInfo.processInfo.environment["PORT"].flatMap(Int.init) ?? 49964)
    var failed = false
    Thread.detachNewThread {
      let main = DispatchQueue.main
      func wait(_ t: Double) { Thread.sleep(forTimeInterval: t) }
      func check(_ what: String, _ good: Bool, _ text: String) {
        print("\(good ? "ok  " : "FAIL") \(what): \(text)")
        if !good { failed = true }
      }
      /// Lets it settle for a second, then judges `time` seconds.
      func judge(_ what: String, sound: Bool, voice: Bool, _ time: Double, openings most: Int, during: () -> Void = {}) {
        let before = main.sync { audio.openings }, lost = ClientAudio.refused
        during()
        wait(1)
        let from = s.now
        wait(time)
        let to = s.now, after = main.sync { audio.openings }
        wait(0.1)
        let got = s.take(), a = whole(got.heard, from, to), b = whole(got.voice, from, to)
        let good = (sound ? a > 0.98 : a < 0.02) && (voice ? b > 0.98 : b < 0.02) && after - before <= most && ClientAudio.refused - lost <= Int(time / 60)
        if !good || CommandLine.arguments.contains("--holes") {
          for (name, x, on) in [("sound", got.heard, sound), ("voice", got.voice, voice)] where on {
            let gaps = (Int(from * 50)..<min(Int(to * 50), x.count / 960)).filter { i in x[i * 960..<i * 960 + 960].reduce(0) { $0 + $1 * $1 } <= 960 * 0.01 }
            if !gaps.isEmpty { print("     \(name) missing at", gaps.map { String(format: "%.2f", Double($0) / 50 - from) }.joined(separator: " ")) }
          }
        }
        check(what, good, String(format: "sound here %.0f%%, voice there %.0f%%, devices opened %d times, pieces lost %d", a * 100, b * 100, after - before, ClientAudio.refused - lost))
      }
      main.sync { audio.listen = true; audio.begin() }
      if CommandLine.arguments.contains("--voice") {  // voice alone, to compare with
        main.sync { audio.switchMic() }
        judge("only voice", sound: false, voice: true, minutes * 60, openings: 1) { s.set(app: true) }
        exit(failed ? 1 : 0)
      }
      judge("nobody listens, sound", sound: true, voice: false, 3, openings: 0) { s.set(sound: true) }
      main.sync { audio.switchMic() }
      judge("an app listens", sound: true, voice: true, minutes * 60, openings: phone ? 2 : 1) { s.set(app: true) }
      judge("another output or input", sound: true, voice: true, 5, openings: 1) { main.sync { audio.configure() } }
      judge("sound ends", sound: false, voice: true, 3, openings: 0) { s.set(sound: false) }
      judge("sound begins again", sound: true, voice: true, 5, openings: 0) { s.set(sound: true) }
      for round in 1...4 {
        judge("the app stops, round \(round)", sound: true, voice: false, 2, openings: 1) { s.set(app: false) }
        judge("the app listens, round \(round)", sound: true, voice: true, 3, openings: 1) { s.set(app: true) }
      }
      s.set(app: false, sound: false)
      wait(1)
      judge("an app listens before any sound", sound: false, voice: true, 2, openings: 1) { s.set(app: true) }
      judge("then sound", sound: true, voice: true, 5, openings: 1) { s.set(sound: true) }
      s.end()
      wait(0.2)
      print(failed ? "FAIL" : "PASS")
      exit(failed ? 1 : 0)
    }
    dispatchMain()
  }
}
