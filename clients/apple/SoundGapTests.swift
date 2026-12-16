// Sound while the viewer's loop is held up, as by a picture that takes 30 to
// 60 ms to decode: a real session on this computer, a tone from its host, and
// a stand-in for the speakers that takes 512 frames every 10.7 ms and keeps
// them. Nothing is played aloud and no device is opened.
// Run with clients/apple/sound-gap-test.sh [FOLDER for the recordings].
// --film ADDRESS CODE: the same against a host elsewhere that plays
// a film with a flash and a beep once a second (sound-film.sh), to see
// whether sound and picture stay together.
import AVFoundation

func seconds() -> Double { ProcessInfo.processInfo.systemUptime }

final class Trial: @unchecked Sendable {
  var film: (address: String, code: String)?
  var flashes: [Double] = [], steps: [Double] = [], aheads: [Int] = [], begun = 0.0
  private var bright = false, base = [UInt8](repeating: 0, count: 1920 * 1080 * 4), movie = [UInt8](repeating: 0, count: 1920 * 1080 * 4)
  private(set) var pictures = 0, cards = 0, misses = 0
  let audio = ClientAudio()
  let stalls: [Double], until: Double
  private let worker = DispatchQueue(label: "viewer", qos: .userInteractive)
  private var viewer: OpaquePointer!, running = true, passes = 0.0, held = 0, wide = 0.0
  var heard: [Float] = [], start = 0.0, delay = 0.0, ages: [Int] = []
  init(_ stalls: [Double], until: Double = .infinity) { (self.stalls, self.until) = (stalls, until) }

  func run(_ port: Int, _ time: Double) -> (holes: Int, silent: Double, longest: Double) {
    let address = film?.address ?? "127.0.0.1:\(port)", code = film?.code ?? "12345678", ended = DispatchGroup()
    if film == nil { ended.enter() }
    start = seconds()
    if film == nil { Thread.detachNewThread { [self] in
      Thread.current.qualityOfService = .userInteractive
      let far = live_new(1)!
      live_pairing(far, nil, 1)
      var settings = Settings()
      guard live_open(far, address, "12345678", "", "", &settings) > 0 else { fatalError("host open") }
      start = seconds()
      var due = start, at = 0, block = [Float](repeating: 0, count: 960)
      while running {
        if live_step(far) < 0 { break }
        while seconds() >= due {
          due += 0.01
          for i in 0..<480 {
            let mark = (at + i) % 48000 < 2400  // twice as loud, once a second
            let v = (mark ? 0.4 : 0.2) * sin(Float((at + i) % 48000) * 440 * 2 * .pi / 48000)
            (block[2 * i], block[2 * i + 1]) = (v, v)
          }
          at += 480
          _ = live_capture(far, block, 480)
        }
        usleep(500)
      }
      live_close(far)
      live_free(far)
      ended.leave()
    } }
    usleep(200_000)
    worker.sync {
      viewer = live_new(0)!
      var settings = Settings()
      (settings.width, settings.height, settings.scale) = film == nil ? (1280, 720, 1) : (1920, 1080, 1)
      if film != nil { live_pairing(viewer, nil, 1); live_metal(viewer) }
      guard live_open(viewer, address, code, "", "", &settings) > 0 else { fatalError("viewer open") }
      for _ in 0..<400 { _ = live_step(viewer); usleep(1000) }
    }
    audio.listen = true
    audio.begin()
    ended.enter()
    pump(ended)
    // The speakers.
    let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
    let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 512)!
    out.frameLength = 512
    begun = seconds()
    var due = begun
    Thread.setThreadPriority(1)
    while due < begun + time {
      due += 512 / 48000
      usleep(UInt32(max(0, due - seconds()) * 1e6))
      audio.played(out)
      heard += UnsafeBufferPointer(start: out.floatChannelData![0], count: 512)
    }
    worker.sync { running = false }
    ended.wait()
    // After the first five seconds: silence longer than a millisecond.
    var holes = 0, silent = 0, longest = 0, quiet = 0
    for v in heard.dropFirst(5 * 48000) {
      if v == 0 { quiet += 1; continue }
      if quiet > 48 { (holes, silent, longest) = (holes + 1, silent + quiet, max(longest, quiet)) }
      quiet = 0
    }
    // Silent to the end: no sound came back after that.
    if quiet > 48 { (holes, silent, longest) = (holes + 1, silent + quiet, max(longest, quiet)) }
    // From the host taking a mark to the speakers taking it.
    var delays: [Double] = [], i = 5 * 48000
    while i < heard.count {
      if abs(heard[i]) > 0.28 {
        delays.append((begun - start + Double(i) / 48000).truncatingRemainder(dividingBy: 1))
        i += 24000
      } else { i += 1 }
    }
    delay = delays.isEmpty ? 0 : delays.sorted()[delays.count / 2] * 1000
    ages = delays.map { Int($0 * 1000) }
    return (holes, Double(silent) / 48, Double(longest) / 48)
  }
  private func pump(_ ended: DispatchGroup) {
    worker.asyncAfter(deadline: .now() + 0.001) { [self] in
      guard running else { live_close(viewer); live_free(viewer); ended.leave(); return }
      let before = seconds()
      if live_step(viewer) < 0 { print("the session ended"); exit(2) }
      if film != nil { steps.append(seconds() - before); look() }
      // A slow picture, four times a second.
      if !stalls.isEmpty, seconds() > passes + 0.25, seconds() < start + until {
        passes = seconds()
        usleep(UInt32(stalls[held % stalls.count] * 1000))
        held += 1
      }
      audio.pump(viewer)
      pump(ended)
    }
  }
  /// The flash in the middle of the film, as the app gets the picture.
  private func look() {
    var sample = Sample()
    guard live_layers(viewer, &base, &movie, &sample) > 0 else { return }
    pictures += 1
    var light = 0
    if sample.movie_width > 0, let p = live_picture(viewer) {
      let picture = Unmanaged<CVPixelBuffer>.fromOpaque(p).takeRetainedValue()
      cards += 1
      CVPixelBufferLockBaseAddress(picture, .readOnly)
      let planar = CVPixelBufferIsPlanar(picture), row = planar ? CVPixelBufferGetBytesPerRowOfPlane(picture, 0) : CVPixelBufferGetBytesPerRow(picture)
      let at = planar ? CVPixelBufferGetBaseAddressOfPlane(picture, 0)! : CVPixelBufferGetBaseAddress(picture)!
      let (w, h) = (CVPixelBufferGetWidth(picture), CVPixelBufferGetHeight(picture))
      light = Int(at.load(fromByteOffset: h / 2 * row + w / 2 * (planar ? 1 : 4), as: UInt8.self))
      CVPixelBufferUnlockBaseAddress(picture, .readOnly)
    } else {
      light = Int((sample.movie_width > 0 ? movie : base)[(540 * 1920 + 960) * 4])
    }
    let now = light > 150
    if now && !bright { flashes.append(seconds()) }
    bright = now
  }
  /// For each flash, how much later the speakers take the beep, by second.
  func apart() -> [Int] {
    var beeps: [Double] = [], i = 0
    while i < heard.count {
      if abs(heard[i]) > 0.28 { beeps.append(begun + Double(i) / 48000); i += 24000 } else { i += 1 }
    }
    return flashes.compactMap { f in beeps.min { abs($0 - f) < abs($1 - f) }.map { Int(($0 - f) * 1000) } }
  }
  func save(_ name: String) throws {
    guard CommandLine.arguments.count > 1 else { return }
    let format = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
    let all = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(heard.count))!
    all.frameLength = all.frameCapacity
    all.floatChannelData![0].update(from: heard, count: heard.count)
    let url = URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent(name + ".wav")
    try AVAudioFile(forWriting: url, settings: format.settings).write(from: all)
  }
}

@main struct SoundGapTests {
  static func main() throws {
    var failed = false
    if CommandLine.arguments.last == "--back" {
      // Slow pictures for 15 s, then none: how old the sound is, second by second.
      let trial = Trial([30, 45, 60, 38], until: 15)
      _ = trial.run(49975, 110)
      print("sound's age in ms, from second 5: \(trial.ages)")
      return
    }
    if let at = CommandLine.arguments.firstIndex(of: "--film") {
      // Slow pictures for the first 20 s on top of the film's own, then only the film.
      let trial = Trial([30, 45, 60, 38], until: 20)
      trial.film = (CommandLine.arguments[at + 1], CommandLine.arguments[at + 2])
      let (holes, silent, longest) = trial.run(0, 115)
      let steps = trial.steps.sorted()
      print("\(trial.pictures) pictures, \(trial.cards) from the decoder, \(trial.flashes.count) flashes")
      print("longest steps, ms: \(steps.suffix(8).map { Int($0 * 1000) }), over 20 ms: \(steps.filter { $0 > 0.02 }.count)")
      print("holes: \(holes), \(Int(silent)) ms silent, longest \(Int(longest)) ms")
      print("sound after its picture, ms, flash by flash: \(trial.apart())")
      return
    }
    for (i, (name, stalls, most)) in [
      ("smooth", [], 0), ("slow-30", [30], 1), ("slow-30-to-60", [30, 45, 60, 38], 3),
    ].enumerated() as EnumeratedSequence<[(String, [Double], Int)]> {
      let trial = Trial(stalls)
      let (holes, silent, longest) = trial.run(49971 + i, 25)
      try trial.save(name)
      let bad = holes > most
      failed = failed || bad
      print("\(bad ? "FAIL" : "ok  ") \(name): \(holes) holes in 20 s, \(Int(silent)) ms silent, longest \(Int(longest)) ms, sound \(Int(trial.delay)) ms old")
    }
    if failed { exit(1) }
    print("PASS")
  }
}
