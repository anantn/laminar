// The microphone's way into a Mac host whose pictures hold the session loop up:
// known speech from a viewer through the real transport, HostAudio and MicFeed.
// Built in one file with HostAudio.swift and Microphone.swift by
// voice-busy-mac.sh. No device takes part: the CoreAudio calls below stand in
// for the system's and keep what an app would record. Built with DEVICE it goes
// through the installed driver instead and records from "Laminar Mic", for a
// virtual Mac: it asks for the microphone there.
let flags = CommandLine.arguments
func note(_ items: Any...) {}  // the host's log
final class InputSwitch {  // leaves this Mac's default input alone
  func follow(_ wanted: Bool) {}
  func end() {}
}

// ---- "Laminar Mic", 256 frames at a time on its own clock.
func seconds() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e9 }
final class Device: @unchecked Sendable {
  static let shared = Device()
  let lock = NSLock()
  var block: AudioDeviceIOBlock?
  var running = false, began = 0.0
  var pcm = [Float]()
  #if DEVICE
  var proc: AudioDeviceIOProcID?
  func record() {
    let allowed = DispatchSemaphore(value: 0)
    AVCaptureDevice.requestAccess(for: .audio) { if $0 { allowed.signal() } }
    guard allowed.wait(timeout: .now() + 60) == .success else { VoiceTest.fail("no microphone permission") }
    guard let input = MicFeed.find("in.kix.laminar.mic.input") else { VoiceTest.fail("Laminar Mic is not installed") }
    let made = AudioDeviceCreateIOProcIDWithBlock(&proc, input, nil) { _, data, _, _, _ in
      let b = data.pointee.mBuffers, now = seconds()
      guard let p = b.mData?.assumingMemoryBound(to: Float.self) else { return }
      let channels = Int(b.mNumberChannels), n = Int(b.mDataByteSize) / 4 / channels
      self.lock.withLock {
        if self.began == 0 { self.began = now - Double(n) / 48000 }
        for i in 0..<n { self.pcm.append(p[i * channels]) }
      }
    }
    guard made == noErr, AudioDeviceStart(input, proc) == noErr else { VoiceTest.fail("record") }
  }
  #else
  func record() {}
  #endif
  func start() {
    lock.withLock { running = true }
    if began > 0 { return }
    began = seconds()
    let thread = Thread {
      var out = [Float](repeating: 0, count: 256), n = 0
      while true {
        n += 1
        let wait = self.began + Double(n) * 256 / 48000 - seconds()
        if wait > 0 { Thread.sleep(forTimeInterval: wait) }
        for i in 0..<256 { out[i] = 0 }
        if let block = self.lock.withLock({ self.running ? self.block : nil }) {
          out.withUnsafeMutableBytes { raw in
            var list = AudioBufferList(
              mNumberBuffers: 1,
              mBuffers: AudioBuffer(mNumberChannels: 1, mDataByteSize: 1024, mData: raw.baseAddress))
            var nothing = AudioBufferList(), t = AudioTimeStamp(), t2 = t, t3 = t
            block(&t, &nothing, &t2, &list, &t3)
          }
        }
        self.lock.withLock { self.pcm += out }
      }
    }
    thread.qualityOfService = .userInteractive
    thread.start()
  }
}
#if !DEVICE
func AudioDeviceCreateIOProcIDWithBlock(
  _ id: UnsafeMutablePointer<AudioDeviceIOProcID?>, _ device: AudioObjectID, _ queue: DispatchQueue?,
  _ block: @escaping AudioDeviceIOBlock
) -> OSStatus {
  Device.shared.lock.withLock { Device.shared.block = block }
  id.pointee = { _, _, _, _, _, _, _ in 0 }
  return 0
}
@discardableResult func AudioDeviceDestroyIOProcID(_ device: AudioObjectID, _ id: AudioDeviceIOProcID) -> OSStatus { 0 }
@discardableResult func AudioDeviceStart(_ device: AudioObjectID, _ id: AudioDeviceIOProcID?) -> OSStatus {
  Thread.sleep(forTimeInterval: 0.03)  // as the real one takes
  Device.shared.start()
  return 0
}
@discardableResult func AudioDeviceStop(_ device: AudioObjectID, _ id: AudioDeviceIOProcID?) -> OSStatus {
  Device.shared.lock.withLock { Device.shared.running = false }
  return 0
}
func AudioObjectGetPropertyData(
  _ id: AudioObjectID, _ a: UnsafePointer<AudioObjectPropertyAddress>, _ n: UInt32, _ q: UnsafeRawPointer?,
  _ size: UnsafeMutablePointer<UInt32>, _ out: UnsafeMutableRawPointer
) -> OSStatus {
  guard a.pointee.mSelector == kAudioHardwarePropertyTranslateUIDToDevice else { return -1 }
  out.storeBytes(of: 77, as: AudioObjectID.self)
  return 0
}
@discardableResult func AudioObjectSetPropertyData(
  _ id: AudioObjectID, _ a: UnsafePointer<AudioObjectPropertyAddress>, _ n: UInt32, _ q: UnsafeRawPointer?,
  _ size: UInt32, _ data: UnsafeRawPointer
) -> OSStatus { 0 }
#endif

// ---- What came out, against what went in.
/// Pieces of 60 ms of the original that sound. Each is looked for near where
/// the one before was found; `wrong` are those that are nowhere there.
struct Verdict { var pieces = 0, wrong = 0, holes = 0, at = [Double](), lost = [Double](), delay = 0.0, first = 0.0, jump = 0.0 }
/// Only below about 1.5 kHz: the codec may draw hissing sounds anew.
func low(_ x: [Float]) -> [Float] {
  var x = x
  for _ in 0..<2 {
    var sum: Float = 0, y = x
    for i in 0..<x.count {
      sum += x[i] - (i >= 16 ? x[i - 16] : 0)
      y[i] = sum / 16
    }
    x = y
  }
  return x
}
func judge(_ sentRaw: [Float], _ gotRaw: [Float], from: Int) -> Verdict {
  let w = 2880, sent = low(sentRaw), got = low(gotRaw)
  func like(_ a: Int, _ b: Int) -> Float {
    guard b >= 0, b + w <= got.count else { return 0 }
    var xy: Float = 0, xx: Float = 0, yy: Float = 0
    for i in stride(from: 0, to: w, by: 2) {
      let x = sent[a + i], y = got[b + i]
      xy += x * y; xx += x * x; yy += y * y
    }
    return xy / max(1e-9, (xx * yy).squareRoot())
  }
  func find(_ a: Int, _ from: Int, _ to: Int) -> (Float, Int) {
    var best: (Float, Int) = (0, from)
    for d in stride(from: from, through: to, by: 4) { let l = like(a, a + d); if l > best.0 { best = (l, d) } }
    for d in best.1 - 3...best.1 + 3 { let l = like(a, a + d); if l > best.0 { best = (l, d) } }
    return best
  }
  var v = Verdict(), delays = [Double](), heard = 0
  for a in stride(from: from, to: sent.count - w, by: w) {
    let power = sent[a..<a + w].reduce(0) { $0 + $1 * $1 } / Float(w)
    guard power > 0.0004 else { continue }
    v.pieces += 1
    // Anywhere from 0 to 400 ms late.
    let (l, d) = find(a, 0, 19200)
    if l < 0.8 { v.wrong += 1; v.lost.append(Double(a) / 48000); continue }
    let late = Double(d) / 48
    if let before = delays.last, a - heard <= 4 * w { v.jump = max(v.jump, abs(late - before)) }
    delays.append(late)
    heard = a
  }
  // Digital silence of 2 ms and more where the original sounds is a hole.
  v.first = delays.prefix(10).reduce(0, +) / 10
  delays.sort()
  if let mid = delays.isEmpty ? nil : delays[delays.count / 2] {
    v.delay = mid
    let shift = Int(mid * 48)
    // Not before the voice began: then it only started later.
    var run = 0, begun = false
    for i in from..<sent.count {
      let j = i + shift
      if j < gotRaw.count, gotRaw[j] == 0 { run += 1; continue }
      defer { begun = true }
      if begun, run >= 96, sentRaw[(i - run)..<(i - run + 96)].reduce(0, { $0 + $1 * $1 }) / 96 > 0.0004 { v.holes += 1; v.at.append(Double(i - run) / 48000) }
      run = 0
    }
  }
  return v
}

@main struct VoiceTest {
  nonisolated(unsafe) static var finished = false, up = false, passes = 0
  static func fail(_ why: String) -> Never { print("FAIL:", why); exit(1) }

  static func host(_ address: String, _ steady: Double, _ rate: Double) {
    let l = live_new(1)!
    live_pairing(l, nil, 1)
    _ = live_microphone(l, 1)
    var s = Settings()
    guard live_open(l, address, "12345678", "", "", &s) > 0 else { fail("host") }
    let audio = HostAudio()
    audio.configure(SCStreamConfiguration())
    up = true
    var picture = seconds()
    while !finished && live_step(l) >= 0 {  // the session loop: step, sound, picture
      audio.pump(l)
      passes += 1
      if steady > 0 && seconds() >= picture {
        picture = max(picture + 1 / rate, seconds())
        Thread.sleep(forTimeInterval: steady)
      } else {
        Thread.sleep(forTimeInterval: 0.001)
      }
    }
    live_free(l)
  }

  static func main() {
    setvbuf(stdout, nil, _IOLBF, 0)
    let given = flags.dropFirst().compactMap(Double.init)
    guard given.count == 2, let path = flags.last,
      let sound = FileManager.default.contents(atPath: path) else { fail("usage: MS RATE [--spoil] speech.f32") }
    var sent = sound.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
    Device.shared.record()
    // --open: pictures have run for a while when the microphone opens, twice,
    // and the person speaks at once.
    let opening = flags.contains("--open")
    if opening { sent = Array(sent[50400..<218400]) + [Float](repeating: 0, count: 72000) + Array(sent[50400..<218400]) }
    let address = "127.0.0.1:\(ProcessInfo.processInfo.environment["PORT"] ?? "49896")"
    Thread.detachNewThread { host(address, given[0] / 1e3, given[1]) }
    let v = live_new(0)!
    live_pairing(v, nil, 1)
    Thread.sleep(forTimeInterval: 0.3)
    var s = Settings()
    (s.width, s.height, s.scale) = (320, 240, 1)
    guard live_open(v, address, "12345678", "", "", &s) > 0 else { fail("viewer") }
    while !up || live_microphone(v, -1) != 1 { live_step(v); usleep(1000) }
    let settle = seconds() + (opening ? 3 : 0.5)
    while seconds() < settle { live_step(v); usleep(1000) }
    let start = seconds()
    passes = 0
    var i = 0
    while i < sent.count / 480 {
      guard live_step(v) >= 0 else { fail("viewer lost") }
      if seconds() >= start + Double(i + 1) * 0.01 {
        _ = live_capture(v, Array(sent[i * 480..<i * 480 + 480]), 480)
        i += 1
      }
      usleep(500)
    }
    let loop = Double(passes) / (seconds() - start), end = seconds() + 0.5
    while seconds() < end { live_step(v); usleep(1000) }
    finished = true
    // What the app recorded, from the moment the speech began.
    var got = Device.shared.lock.withLock { Device.shared.pcm }
    let skew = Int((Device.shared.began - start) * 48000)
    got = skew >= 0 ? [Float](repeating: 0, count: skew) + got : Array(got.dropFirst(-skew))
    if let out = ProcessInfo.processInfo.environment["VOICE_OUT"] {
      got.withUnsafeBytes { try? Data($0).write(to: URL(fileURLWithPath: out)) }
    }
    // Spoil a good recording: 10 ms gone in every 200.
    if flags.contains("--spoil") { got = got.enumerated().filter { $0.offset % 9600 >= 480 }.map(\.element) }
    let r = judge(sent, got, from: opening ? 0 : 48000)
    print(
      String(
        format: "\(opening ? "opened with " : "")pictures %.0f ms at %.0f/s, %.0f passes/s: %d of %d pieces of speech wrong, %d holes, delay %.0f ms (%.0f at first), largest jump %.0f ms",
        given[0], given[1], loop, r.wrong, r.pieces, r.holes, r.delay, r.first, r.jump))
    if (1...20).contains(r.lost.count) { print("wrong at", r.lost.map { String(format: "%.2f", $0) }.joined(separator: " "), "s") }
    if !r.at.isEmpty { print("holes at", r.at.map { String(format: "%.2f", $0) }.joined(separator: " "), "s of", sent.count / 48000) }
    // An idle host may lose the first 20 ms at each opening, as it always has.
    let few = opening ? (given[0] == 0 ? 2 : 0) : 1
    let pass = r.pieces > (opening ? 30 : 40) && r.wrong <= few && r.holes <= 2 && r.delay < 150 && r.jump <= 25
    print(pass ? "PASS" : "FAIL")
    exit(pass ? 0 : 1)
  }
}
