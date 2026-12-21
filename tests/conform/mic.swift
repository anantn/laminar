// The macOS half of mic.cpp: a generated tone from a viewer through the real
// transport and the host's own MicFeed into "Laminar Mic", recorded back from
// that device alone. Needs the driver installed, and microphone permission for
// whatever runs it. Run with tests/conform/mic-mac.sh.
import AVFoundation
import CoreAudio

func seconds() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
func fail(_ why: String) -> Never { print("FAIL:", why); exit(1) }

@main struct MicTest {
  nonisolated(unsafe) static var heard: [(at: Double, pcm: [Float])] = []
  nonisolated(unsafe) static var finished = false, up = false, start = 0.0
  static let using = CommandLine.arguments.contains("--use")
  nonisolated(unsafe) static var losing = CommandLine.arguments.contains("--loss")
  static let lock = NSLock()
  static let step = 2 * Float.pi * 440 / 48000

  static func input() -> AudioObjectID {
    var a = AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyTranslateUIDToDevice, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    var uid = "in.kix.laminar.mic.input" as CFString, id = AudioObjectID(0), size: UInt32 = 4
    withUnsafeMutablePointer(to: &uid) {
      _ = AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &a, 8, $0, &size, &id)
    }
    return id
  }
  static func host(_ address: String) {
    let l = live_new(1)!
    live_pairing(l, nil, 1)
    _ = live_microphone(l, MicFeed.device == nil ? 0 : using ? 2 : 1)
    var s = Settings()
    guard live_open(l, address, "12345678", "", "", &s) > 0, let feed = MicFeed() else { fail("host") }
    let use = using ? MicUse() : nil
    up = true
    var due = seconds(), block = [Float](repeating: 0, count: 480)
    while !finished && live_step(l) >= 0 {
      while seconds() >= due {  // as HostAudio does
        due += 0.01
        if let use { _ = live_mic_use(l, use.now ? 1 : 0) }
        var stamp = AudioStamp()
        if losing && start > 0 && seconds() > start + 1.2 {  // as an audio daemon restart does
          losing = false
          feed.lose()
        }
        if live_render(l, &block, &stamp) == 1 {
          feed.play(block, decoded: stamp.decoded, at: DispatchTime.now().uptimeNanoseconds)
        }
      }
      usleep(500)
    }
    live_free(l)
  }

  // The viewer speaks all the time. Its voice may leave only while the
  // recorder runs, and the viewer must hear about both ends of that quickly:
  // it opens and closes its real microphone on this.
  static func listening(_ v: OpaquePointer, _ device: AudioObjectID, _ proc: AudioDeviceIOProcID?) -> Never {
    var i = 0, due = seconds(), worst = (0.0, 0.0)
    func run(_ time: Double, until wanted: Int32) -> Double? {
      let from = seconds()
      while seconds() < from + time {
        guard live_step(v) >= 0 else { fail("viewer lost") }
        if live_mic_use(v, -1) == wanted { return seconds() - from }
        if seconds() >= due {
          due += 0.01
          let pcm = (0..<480).map { 0.25 * sin(Float((i * 480 + $0) % 1200) * step) }
          _ = live_capture(v, pcm, 480)
          i += 1
        }
        usleep(500)
      }
      return nil
    }
    let never: Int32 = 9
    guard live_mic_use(v, -1) == 0, run(1.5, until: 1) == nil else { fail("listening before any app") }
    for round in 0..<4 {
      lock.withLock { heard = [] }
      guard AudioDeviceStart(device, proc) == noErr, let on = run(2, until: 1) else { fail("start not noticed") }
      _ = run(0.8, until: never)
      let loud = lock.withLock { heard }.count { ($0.pcm.map(abs).max() ?? 0) > 0.02 }
      AudioDeviceStop(device, proc)
      guard loud > 20, let off = run(2, until: 0) else { fail("stop not noticed, or no voice: \(loud)") }
      worst = (max(worst.0, on), max(worst.1, off))
      // The voice's own playing goes on for a second here: it must not count.
      guard run(round == 3 ? 2.5 : 0.4, until: 1) == nil else { fail("our own playing counts as an app") }
    }
    print(String(format: "the viewer hears of a listening app within %.0f ms, of its end within %.0f ms", worst.0 * 1000, worst.1 * 1000))
    let pass = worst.0 < 0.2 && worst.1 < 0.2
    print(pass ? "PASS" : "FAIL")
    exit(pass ? 0 : 1)
  }

  static func main() {
    setvbuf(stdout, nil, _IOLBF, 0)
    // Never ask: a prompt on someone's Mac is not this test's business.
    guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { fail("no microphone permission here") }
    let device = input()
    guard device != 0, MicFeed.device != nil else { fail("Laminar Mic is not installed") }
    let address = "127.0.0.1:49898"
    Thread.detachNewThread { host(address) }
    var proc: AudioDeviceIOProcID?
    let made = AudioDeviceCreateIOProcIDWithBlock(&proc, device, nil) { _, data, _, _, _ in
      let b = data.pointee.mBuffers, now = seconds()
      guard let p = b.mData?.assumingMemoryBound(to: Float.self) else { return }
      let n = Int(b.mDataByteSize) / 4 / Int(b.mNumberChannels)
      let pcm = (0..<n).map { p[$0 * Int(b.mNumberChannels)] }
      lock.withLock { heard.append((now, pcm)) }
    }
    guard made == noErr, using || AudioDeviceStart(device, proc) == noErr else { fail("record") }
    usleep(300_000)
    let v = live_new(0)!
    live_pairing(v, nil, 1)
    var s = Settings()
    (s.width, s.height, s.scale) = (320, 240, 1)
    guard live_open(v, address, "12345678", "", "", &s) > 0 else { fail("viewer") }
    while !up { _ = live_step(v); usleep(1000) }
    guard live_microphone(v, -1) == 1 else { fail("microphone not offered") }

    if using { listening(v, device, proc) }

    // The same script as mic.cpp: on 3 s, off 1 s, on 0.5 s, off 0.5 s.
    let lost = losing
    start = seconds() + 0.5
    var off1 = 0.0, on2 = 0.0, off2 = 0.0, i = 0
    while i < 500 {
      guard live_step(v) >= 0 else { fail("viewer lost") }
      if seconds() >= start + Double(i + 1) * 0.01 {
        if i < 300 || (400..<450).contains(i) {
          if i == 400 { on2 = seconds() }
          let pcm = (0..<480).map { 0.25 * sin(Float((i * 480 + $0) % 1200) * step) }
          _ = live_capture(v, pcm, 480)
        } else if i == 300 || i == 450 {
          _ = live_audio_route(v, 0)
          if i == 300 { off1 = seconds() } else { off2 = seconds() }
        }
        i += 1
      }
      usleep(500)
    }
    finished = true
    AudioDeviceStop(device, proc)
    let all = lock.withLock { heard }
    let loud = all.filter { ($0.pcm.map(abs).max() ?? 0) > 0.02 }
    let first = loud.first { $0.at > start }?.at ?? 0, last1 = loud.last { $0.at < on2 }?.at ?? 0
    let second = loud.first { $0.at > on2 }?.at ?? 0, last2 = loud.last?.at ?? 0
    let early = loud.contains { $0.at < start }
    // Windows of 20 ms, so clock corrections can't hide the tone.
    let middle = all.filter { $0.at > start + 1 && $0.at < start + 2.8 }
    let pcm = middle.flatMap(\.pcm)
    var tone: Float = 0, energy: Float = 0, silent = 0
    for w in stride(from: 0, to: pcm.count - 959, by: 960) {
      var re: Float = 0, im: Float = 0, e: Float = 0
      for k in 0..<960 { let x = pcm[w + k], a = Float((w + k) % 1200) * step; re += x * cos(a); im += x * sin(a); e += x * x }
      tone += 2 * (re * re + im * im) / 960
      energy += e
    }
    silent = middle.count { ($0.pcm.map(abs).max() ?? 0) <= 0.02 }
    if lost {
      let gap = Double(silent * middle[0].pcm.count) / 48000
      print(String(format: "device lost mid-tone: silent for %.2f s", gap))
      let pass = gap > 0.3 && gap < 0.9 && second > 0 && second - on2 < 0.2 && last2 - off2 < 0.25
      print(pass ? "PASS" : "FAIL")
      exit(pass ? 0 : 1)
    }
    let ms = { (x: Double) in String(format: "%.0f", x * 1000) }
    print("delay \(ms(first - start)) ms, \(ms(second - on2 + 0.01)) ms after switching on again; sound after off \(ms(last1 - off1)) and \(ms(last2 - off2)) ms")
    print("\(silent) of \(middle.count) recorded blocks silent mid-tone, \(Int(100 * tone / max(energy, 1e-9)))% of the energy is the tone")
    let pass = first > 0 && second > 0 && !early && first - start < 0.2 && second - on2 < 0.2 && last1 - off1 < 0.25
      && last2 - off2 < 0.25 && middle.count > 100 && silent == 0 && tone > 0.9 * energy
    print(pass ? "PASS" : "FAIL")
    exit(pass ? 0 : 1)
  }
}
