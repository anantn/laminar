import CoreAudio
import Foundation

/// Plays the viewer's voice into the hidden half of the Laminar Mic driver.
/// Apps record it from "Laminar Mic". Runs only while voice is arriving.
final class MicFeed: @unchecked Sendable {
  // Used only on this queue: calls can wait while the audio daemon restarts.
  private let hal = DispatchQueue(label: "microphone")
  private var device = AudioObjectID(kAudioObjectUnknown)
  private var proc: AudioDeviceIOProcID?
  // When the device last asked for samples, or was last opened.
  private var asked: UInt64 = 0
  private var taking = false  // it has asked since it was started
  private let lock = NSLock()
  // Voice waiting for the device: one block of 10 ms to start. A plain ring, as
  // both sides use it at once, each its own part.
  private static let size = 4800
  private let queue = UnsafeMutablePointer<Float>.allocate(capacity: size)
  private var head = 0, tail = 0, primed = false
  private var decoded: UInt64 = 0
  private var heard: UInt64 = 0

  /// The driver's feed, or nil while the driver isn't installed.
  static var device: AudioObjectID? { find("in.kix.laminar.mic.feed") }
  static func find(_ name: String) -> AudioObjectID? {
    var a = AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var uid = name as CFString
    var id = AudioObjectID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout<AudioObjectID>.size)
    let status = withUnsafeMutablePointer(to: &uid) {
      AudioObjectGetPropertyData(
        AudioObjectID(kAudioObjectSystemObject), &a, UInt32(MemoryLayout<CFString>.size), $0,
        &size, &id)
    }
    return status == noErr && id != kAudioObjectUnknown ? id : nil
  }

  init?() {
    queue.initialize(repeating: 0, count: Self.size)
    guard open() else { return nil }
  }
  deinit {
    close()
    queue.deallocate()
  }

  private func close() {
    guard let proc else { return }
    AudioDeviceStop(device, proc)
    AudioDeviceDestroyIOProcID(device, proc)
    self.proc = nil
  }
  private func open() -> Bool {
    guard let device = Self.device else { return false }
    self.device = device
    var a = AudioObjectPropertyAddress(
      mSelector: kAudioDevicePropertyBufferFrameSize, mScope: kAudioObjectPropertyScopeGlobal,
      mElement: kAudioObjectPropertyElementMain)
    var frames: UInt32 = 256
    AudioObjectSetPropertyData(device, &a, 0, nil, 4, &frames)
    let status = AudioDeviceCreateIOProcIDWithBlock(&proc, device, nil) {
      [unowned self] _, _, _, output, _ in
      let list = UnsafeMutableAudioBufferListPointer(output)
      guard let data = list.first?.mData?.assumingMemoryBound(to: Float.self) else { return }
      self.read(data, Int(list[0].mDataByteSize) / 4)
    }
    return status == noErr && proc != nil
  }
  // A restart of the audio daemon ends the device without telling anyone.
  private func reopen() {
    close()
    if open() { AudioDeviceStart(device, proc) }
  }
  #if AUDIO_TEST
    func lose() { hal.sync { close() } }
  #endif

  private func read(_ out: UnsafeMutablePointer<Float>, _ frames: Int) {
    memset(out, 0, frames * 4)
    // The other side holds the lock only to count, so it is free again at once.
    // Never wait longer: one refusal used to cost 5 ms of voice.
    var tries = 0
    while !lock.try() {
      tries += 1
      if tries > 2000 { return }
    }
    defer { lock.unlock() }
    asked = DispatchTime.now().uptimeNanoseconds
    taking = true
    if head - tail >= 480 { primed = true }
    if head - tail < frames { primed = false }
    guard primed else { return }
    for i in 0..<frames { out[i] = queue[(tail + i) % Self.size] }
    tail += frames
  }

  /// How much voice waits for the device, in samples. Nil while it takes none,
  /// so the caller goes by the clock: it isn't started yet, or was lost.
  func waiting(at now: UInt64) -> Int? {
    guard heard != 0 else { return nil }
    return lock.withLock { taking && now < asked + 50_000_000 ? head - tail : nil }
  }

  /// One 10 ms block from live_render. `ahead`: how many samples to keep ready.
  func play(_ pcm: [Float], decoded count: UInt64, at now: UInt64, ahead: Int = 960) {
    if count != decoded {
      if heard == 0 {
        lock.withLock { (tail, asked, taking) = (head, now, false) }
        hal.async { AudioDeviceStart(self.device, self.proc) }
      }
      decoded = count
      heard = now
    } else if heard != 0, now - heard > 1_000_000_000 {
      heard = 0
      hal.async { AudioDeviceStop(self.device, self.proc) }
    }
    guard heard != 0 else { return }
    let (lost, from) = lock.withLock {
      let lost = now > asked + 500_000_000
      // While the device takes nothing only the newest are worth keeping: as
      // many as it needs at once when it does. To fetch them only then would
      // run the decoder dry on the first word.
      let takes = taking && now < asked + 50_000_000
      if lost { (asked, taking) = (now, false) }
      tail = max(tail, head + pcm.count - (takes ? Self.size : max(960, ahead)))
      return (lost, head)
    }
    // The device reads nothing from `head` on, so this needs no lock.
    for (i, v) in pcm.enumerated() { queue[(from + i) % Self.size] = v }
    lock.withLock { head = from + pcm.count }
    if lost { hal.async { self.reopen() } }
  }
}

/// Whether some app is recording from "Laminar Mic". The feed above is another
/// device, so our own playing never counts. Only that is read: no sound, and
/// not which app it is.
final class MicUse: @unchecked Sendable {
  private let hal = DispatchQueue(label: "microphone in use")
  private let lock = NSLock()
  private var used = false
  private var device = AudioObjectID(kAudioObjectUnknown)
  private var watch: AudioObjectPropertyListenerBlock?
  private var timer: DispatchSourceTimer?
  private var running = AudioObjectPropertyAddress(
    mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere,
    mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
  var now: Bool { lock.withLock { used } }

  init() {
    // macOS tells within a few milliseconds. The timer finds the device again
    // after the audio daemon restarted, which ends the listener silently.
    let timer = DispatchSource.makeTimerSource(queue: hal)
    timer.schedule(deadline: .now(), repeating: 1, leeway: .milliseconds(200))
    timer.setEventHandler { [weak self] in self?.check() }
    timer.resume()
    self.timer = timer
  }
  deinit {
    timer?.cancel()
    if let watch { AudioObjectRemovePropertyListenerBlock(device, &running, hal, watch) }
  }
  private func check() {
    let found = MicFeed.find("in.kix.laminar.mic.input") ?? AudioObjectID(kAudioObjectUnknown)
    if found != device {
      if let watch { AudioObjectRemovePropertyListenerBlock(device, &running, hal, watch) }
      watch = nil
      device = found
      if found != kAudioObjectUnknown {
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in self?.read() }
        if AudioObjectAddPropertyListenerBlock(found, &running, hal, block) == noErr { watch = block }
      }
    }
    read()
  }
  private func read() {
    var on: UInt32 = 0, size: UInt32 = 4
    // Unreadable counts as nobody.
    let known = AudioObjectGetPropertyData(device, &running, 0, nil, &size, &on) == noErr
    lock.withLock { used = known && on != 0 }
  }
}

/// The Mac's default input. Tests stand in for it.
protocol InputChoice {
  func current() -> String?
  func present(_ uid: String) -> Bool
  func choose(_ uid: String) -> Bool
}

struct SystemInput: InputChoice {
  private static let system = AudioObjectID(kAudioObjectSystemObject)
  private var address = AudioObjectPropertyAddress(
    mSelector: kAudioHardwarePropertyDefaultInputDevice, mScope: kAudioObjectPropertyScopeGlobal,
    mElement: kAudioObjectPropertyElementMain)
  func current() -> String? {
    var a = address, id = AudioObjectID(kAudioObjectUnknown), size: UInt32 = 4
    guard AudioObjectGetPropertyData(Self.system, &a, 0, nil, &size, &id) == noErr, id != kAudioObjectUnknown
    else { return nil }
    var uid: Unmanaged<CFString>?
    a.mSelector = kAudioDevicePropertyDeviceUID
    size = UInt32(MemoryLayout<CFString?>.size)
    guard AudioObjectGetPropertyData(id, &a, 0, nil, &size, &uid) == noErr else { return nil }
    return uid?.takeRetainedValue() as String?
  }
  func present(_ uid: String) -> Bool { MicFeed.find(uid) != nil }
  func choose(_ uid: String) -> Bool {
    var a = address
    guard var id = MicFeed.find(uid) else { return false }
    return AudioObjectSetPropertyData(Self.system, &a, 0, nil, 4, &id) == noErr
  }
}

/// The app's install point for the virtual microphone. Installing asks for an
/// administrator password in macOS's own prompt and restarts the audio daemon,
/// so all sound stops for a second or two. Call both off the main thread.
enum MicDriver {
  private static let bundled = Bundle.main.url(forResource: "LaminarMic", withExtension: "driver")
  private static let installed = URL(
    fileURLWithPath: "/Library/Audio/Plug-Ins/HAL/LaminarMic.driver")
  private static func version(_ url: URL?) -> Int {
    guard let url,
      let data = try? Data(contentsOf: url.appendingPathComponent("Contents/Info.plist")),
      let info = try? PropertyListSerialization.propertyList(from: data, format: nil)
        as? [String: Any]
    else { return 0 }
    return Int(info["CFBundleVersion"] as? String ?? "") ?? 0
  }
  /// Missing, or older than the one inside this app.
  static var needsInstall: Bool { version(installed) < version(bundled) }

  static func install() throws {
    guard let bundled else { throw CocoaError(.fileNoSuchFile) }
    try keepingInput { try run(bundled.path) }
  }
  static func remove() throws { try keepingInput { try run("--remove") } }

  // macOS makes a new microphone the default when it appears. Put back the one
  // the person had, for the few seconds the devices take to return.
  private static func keepingInput(_ work: () throws -> Void) throws {
    let input = SystemInput(), before = input.current()
    try work()
    guard let before else { return }
    for _ in 0..<30 {
      if input.current() != before { _ = input.choose(before) }
      usleep(100_000)
    }
  }

  private static func run(_ argument: String) throws {
    guard let script = Bundle.main.url(forResource: "install-mic", withExtension: "sh") else {
      throw CocoaError(.fileNoSuchFile)
    }
    // Paths go in as arguments, never spliced into the script text.
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    task.arguments = [
      "-e", "on run argv",
      "-e",
      "do shell script \"/bin/bash \" & quoted form of item 1 of argv & \" \" & quoted form of item 2 of argv with prompt \"Laminar wants to change its microphone on this Mac.\" with administrator privileges",
      "-e", "end run", script.path, argument,
    ]
    let errors = Pipe()
    task.standardError = errors
    try task.run()
    let text = String(decoding: errors.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
    task.waitUntilExit()
    guard task.terminationStatus == 0 else {
      throw NSError(
        domain: "LaminarMic", code: Int(task.terminationStatus),
        userInfo: [NSLocalizedDescriptionKey: text.trimmingCharacters(in: .whitespacesAndNewlines)])
    }
  }
}
