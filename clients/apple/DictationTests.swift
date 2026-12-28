// Speaks scripted sentences (synthetic, never played aloud) into Dictation and
// a real loopback session. The host types the result into text views this
// process owns. Its recognizer is a stand-in that knows the script and goes
// only by the sound it gets, so this tests everything but the recognizing.
// No microphone, no OS input injection, no permission is used.
// Run with clients/apple/dictation-test.sh.
import AppKit
import AVFoundation

enum Step {
  case say(String), pause(Double), type(String), key(UInt16), click(Int), stop, lock, mic(Bool)
}

// The far end: live_translate as every host uses it, into private text views.
@MainActor final class FarHost {
  let fields = (0..<2).map { _ in NSTextView(frame: NSRect(x: 0, y: 0, width: 800, height: 600)) }
  var focus = 0, returns = 0, deletes = 0, arrivals: [(Double, String)] = []
  private var policy = InputPolicy()
  func apply(_ a: Action, _ now: Double) {
    if a.kind == 2 { focus = Int(a.x); return }
    var e = Injection()
    guard live_translate(&policy, a, now, &e) else { return }
    let view = fields[focus]
    if e.length > 0 {
      let text = String(decoding: [e.first, e.second].prefix(Int(e.length)), as: UTF16.self)
      view.insertText(text, replacementRange: view.selectedRange())
      arrivals.append((now, text))
    } else if e.mac_key == 36 {
      returns += 1
      view.insertNewline(nil)
      arrivals.append((now, "\n"))
    } else if e.mac_key == 51 {
      deletes += 1
      view.deleteBackward(nil)
    }
  }
  func text(_ i: Int) -> String { fields[i].string }
}

// One take hears sound, then settles the next sentence of the script: at a
// pause of half a second, or when it is told to finish.
struct Recognizer {
  let live: OpaquePointer
  var script: [String]
  private var take: UInt32 = 0, loud = 0, quiet = 0, listens = 0.0
  private var pcm = [Float](repeating: 0, count: 320)
  init(_ live: OpaquePointer, _ script: [String]) { (self.live, self.script) = (live, script) }
  private mutating func settle() {
    if loud > 10, !script.isEmpty { _ = live_words(live, take, 2, script.removeFirst()) }
    (loud, quiet) = (0, 0)
  }
  mutating func run() {
    if listens > 0 {
      guard seconds() >= listens else { return }
      listens = 0
      _ = live_words(live, take, 0, "")
    }
    while true {
      switch live_speech(live, &take, &pcm) {
      case 1:
        (loud, quiet) = (0, 0)
        if loads > 0 { listens = seconds() + loads; return }
        _ = live_words(live, take, 0, "")
      case 2:
        if level(pcm) > 0.01 { loud += 1; quiet = 0 } else { quiet += 1 }
        if quiet == 25 { settle() } else if loud > 10, quiet == 0, loud % 10 == 0, let next = script.first {
          _ = live_words(live, take, 1, next.split(separator: " ").prefix(loud / 10).joined(separator: " "))
        }
      case 3: settle(); _ = live_words(live, take, 3, "")
      case 4: (loud, quiet) = (0, 0)
      default: return
      }
    }
  }
}
let library = ProcessInfo.processInfo.environment["SPEECH_LIBRARY"]
/// How long the stand-in loads before it listens.
nonisolated(unsafe) var loads = 0.0
// One lock for every trial's host, so only one trial may use it.
nonisolated(unsafe) var locked = false

func seconds() -> Double { ProcessInfo.processInfo.systemUptime }

@MainActor final class Trial {
  let host = FarHost()
  let audio = ClientAudio()
  let dictation: Dictation
  let name: String, canLock: Bool
  // Voice the host received, in 10 ms blocks, and what was spoken meanwhile.
  nonisolated(unsafe) var voice: [(at: Double, level: Float)] = []
  nonisolated(unsafe) var decoded: UInt64 = 0
  var spoken: [(at: Double, level: Float)] = [], switched: [Double] = []
  var spokenEnd: [Double] = [], notices: [String] = [], acted: [(Double, Double)] = []
  private let worker = DispatchQueue(label: "viewer")
  nonisolated(unsafe) private var viewer: OpaquePointer!
  nonisolated(unsafe) private var running = true
  private static var port = 49951
  private var watch: Any?, captions: Any?
  var heard: [String] = []
  /// The host says when an app there listens, and whether one does.
  var tells = false
  nonisolated(unsafe) var app = false, hung = false

  init(_ name: String, canLock: Bool = false) {
    (self.name, self.canLock) = (name, canLock)
    dictation = Dictation(audio)
    audio.computer = { name }
  }

  private func connect(_ script: [String]) async {
    let address = "127.0.0.1:\(Self.port)"
    Self.port += 1
    let host = host, canLock = canLock
    Thread.detachNewThread { [self] in
      let far = live_new(1)!
      live_pairing(far, nil, 1)
      var adapter = Adapter()
      adapter.inject = { _, _ in false }
      if canLock { adapter.locked = { locked } }
      live_adapter(far, adapter)
      _ = live_microphone(far, tells ? 2 : 1)
      // SPEECH_LIBRARY: the real model instead of the stand-in.
      if let library { precondition(live_recognizer(far, library) == 1, "turn dictation on first") }
      else { _ = live_dictation(far, 1) }
      var settings = Settings()
      guard live_open(far, address, "12345678", "", "", &settings) > 0 else { fatalError("host open") }
      var recognizer = Recognizer(far, script)
      var told = false, due = seconds(), block = [Float](repeating: 0, count: 480)
      while running {
        while hung && running { usleep(1000) }
        let rc = live_step(far)
        if rc < 0 { break }
        if rc > 0 && !told { told = live_controlling(far, 1) == 1 }
        if rc > 0 { _ = live_mic_use(far, app ? 1 : 0) }
        while seconds() >= due {
          due += 0.01
          var stamp = AudioStamp()
          if live_render(far, &block, &stamp) == 1 {
            voice.append((seconds(), level(block)))
            decoded = stamp.decoded
          }
        }
        if library == nil { recognizer.run() }
        var a = Action()
        while live_input(far, &a) == 1 {
          let action = a, now = seconds()
          DispatchQueue.main.async { MainActor.assumeIsolated { host.apply(action, now) } }
        }
        usleep(500)
      }
      live_close(far)
      live_free(far)
    }
    usleep(200_000)
    await withCheckedContinuation { done in
      worker.async { [self] in
        viewer = live_new(0)!
        var settings = Settings()
        (settings.width, settings.height, settings.scale) = (1280, 720, 1)
        guard live_open(viewer, address, "12345678", "", "", &settings) > 0 else { fatalError("viewer open") }
        for _ in 0..<400 { _ = live_step(viewer); usleep(1000) }
        done.resume()
      }
    }
    pump()
    audio.begin()
  }
  private nonisolated func pump() {
    worker.asyncAfter(deadline: .now() + 0.001) { [self] in
      guard running else { live_close(viewer); live_free(viewer); return }
      _ = live_step(viewer)
      audio.pump(viewer)
      pump()
    }
  }
  private func transmit(_ a: Action) {
    worker.async { [self] in var b = a; precondition(live_input(viewer, &b) == 1) }
  }
  private func person(_ kind: Int32, key: UInt16 = 0, x: Int32 = 0) {
    let a = Action(kind: kind, x: x, y: 0, phase: 0, momentum: 0, key: key, modifiers: 0, input_seq: 0)
    transmit(a)
  }

  func run(_ steps: [Step], speed: Double = 1) async throws {
    let script = steps.compactMap { if case .say(let words) = $0 { return words } else { return nil } }
    await connect(script)
    while !dictation.ready { try await Task.sleep(for: .milliseconds(5)) }
    captions = dictation.$caption.sink { [weak self] text in self?.heard.append(text) }
    watch = dictation.notice.sink { [weak self] text in self?.notices.append(text) }
    let clips = steps.map { if case .say(let words) = $0 { return DictationTests.clips[words]! } else { return [Int16]() } }
    dictation.start()
    while !dictation.listening {
      guard dictation.on else { check(false, "it starts"); running = false; return }
      try await Task.sleep(for: .milliseconds(5))
    }
    var due = seconds()
    @MainActor func play(_ pcm: [Int16]) async throws {
      for i in stride(from: 0, to: pcm.count, by: 800) {
        due += 0.05 / speed
        try await Task.sleep(for: .seconds(max(0, due - seconds())))
        let part = Array(pcm[i..<min(pcm.count, i + 800)]).flatMap { [Float](repeating: Float($0) / 32768, count: 3) }
        audio.hear(part)
        spoken.append((seconds(), level(part)))
      }
    }
    for (step, clip) in zip(steps, clips) {
      switch step {
      case .say: try await play(clip); spokenEnd.append(seconds())
      case .pause(let s): try await play((0..<Int(s * 16000)).map { _ in Int16.random(in: -30...30) })
      case .type(let s): for u in s.utf16 { person(4, key: u) }
      case .key(let k): person(4, key: k)
      case .click(let field): person(2, x: Int32(field))
      case .mic(let on):
        check(audio.micReady, "the host offers a microphone")
        audio.mic = on
        audio.configure()
        switched.append(seconds())
      case .stop: dictation.stop()
      case .lock: locked = true
      }
      if case .say = step {} else if case .pause = step {} else { due = max(due, seconds()) }
    }
    // A busy computer falls behind sound played this fast.
    if speed > 1 { for _ in 0..<100 where dictation.on { try await Task.sleep(for: .milliseconds(50)) } }
    dictation.stop()
    try await Task.sleep(for: .seconds(1))
    running = false
  }

  // For what happens around a dictation: a session, and dictation is offered.
  func open(_ script: [String] = []) async throws {
    running = true
    await connect(script)
    while !dictation.ready { try await Task.sleep(for: .milliseconds(5)) }
    if watch == nil { watch = dictation.notice.sink { [weak self] text in self?.notices.append(text) } }
  }
  func close() async throws {
    running = false
    try await Task.sleep(for: .milliseconds(500))
  }
  /// This side's loop stops for a while.
  func stall(_ time: Double) { worker.async { Thread.sleep(forTimeInterval: time) } }
  // Another session under the same microphone: true if dictation went on in it.
  func continues(_ audio: ClientAudio) -> Bool {
    worker.sync {
      audio.pump(viewer)
      return live_dictate(viewer, 0) == 1
    }
  }
  func within(_ time: Double, _ done: () -> Bool) async throws -> Bool {
    let end = seconds() + time
    while !done() {
      guard seconds() < end else { return false }
      try await Task.sleep(for: .milliseconds(5))
    }
    return true
  }
  func say(_ words: String) async throws {
    let clip = DictationTests.clips[words]!
    for i in stride(from: 0, to: clip.count, by: 800) {
      audio.hear(clip[i..<min(clip.count, i + 800)].flatMap { [Float](repeating: Float($0) / 32768, count: 3) })
      try await Task.sleep(for: .milliseconds(50))
    }
  }

  func check(_ ok: Bool, _ what: String) {
    if !ok { print("     ", (0..<2).map { host.text($0) }, notices, dictation.on) }
    print(ok ? "ok  " : "FAIL", name + ":", what)
    if !ok { failures += 1 }
  }
}
@MainActor var failures = 0
func level(_ pcm: [Float]) -> Float { (pcm.reduce(0) { $0 + $1 * $1 } / Float(max(1, pcm.count))).squareRoot() }

func speech(_ words: String) -> [Int16] {
  let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".wav")
  defer { try? FileManager.default.removeItem(at: file) }
  let say = Process()
  say.executableURL = URL(fileURLWithPath: "/usr/bin/say")
  say.arguments = ["-v", "Samantha", "--data-format=LEI16@16000", "-o", file.path, words]
  try! say.run()
  say.waitUntilExit()
  let f = try! AVAudioFile(forReading: file, commonFormat: .pcmFormatInt16, interleaved: true)
  let b = AVAudioPCMBuffer(pcmFormat: f.processingFormat, frameCapacity: AVAudioFrameCount(f.length))!
  try! f.read(into: b)
  // say pads the end with silence; stop at the last sound so timing is honest.
  var pcm = Array(UnsafeBufferPointer(start: b.int16ChannelData![0], count: Int(b.frameLength)))
  if let end = pcm.lastIndex(where: { abs(Int($0)) > 300 }) { pcm.removeSubrange((end + 1)...) }
  return pcm
}
func words(_ s: String) -> [String] {
  s.lowercased().split { !$0.isLetter && !$0.isNumber && $0 != "'" }.map(String.init)
}
// Word edits needed, as a share of what was said.
func errors(_ got: String, _ want: String) -> Double {
  let a = words(got), b = words(want)
  var row = Array(0...b.count)
  for i in 0..<a.count {
    var last = row[0]
    row[0] = i + 1
    for j in 0..<b.count {
      let next = min(row[j] + 1, row[j + 1] + 1, last + (a[i] == b[j] ? 0 : 1))
      last = row[j + 1]
      row[j + 1] = next
    }
  }
  return Double(row[b.count]) / Double(max(1, b.count))
}

@main @MainActor struct DictationTests {
  static let one = "Thanks for sending the report over.", two = "I think we should move the meeting to Friday."
  static var clips: [String: [Int16]] = [:]
  static let three = "Please check whether the second chart is right."

  static func plain() async throws {
    let t = Trial("plain")
    try await t.run([.say(one), .pause(0.8), .say(two), .pause(1.6), .say(three), .pause(1.5)])
    let text = t.host.text(0)
    print("     ", text)
    t.check(errors(text, [one, two, three].joined(separator: " ")) <= 0.1, "words are right")
    t.check(t.host.deletes == 0 && t.host.returns == 0, "no delete or Return was sent")
    t.check(!text.contains("  ") && text.first?.isWhitespace == false, "spacing")
    t.check(t.heard.contains { two.hasPrefix($0) && $0.count > 5 }, "the caption comes back")
    // Time from the end of the last sentence to its last character on the host.
    if let last = t.host.arrivals.last, let end = t.spokenEnd.last {
      print(String(format: "      typed %.2f s after the last word", last.0 - end))
      t.check(last.0 - end < 1.8, "settles soon after the last word")
    }
  }
  static func typing() async throws {
    let t = Trial("person types too")
    try await t.run([.type("Hi Sam,"), .say(one), .pause(2), .type(" ok"), .key(8), .key(8), .type("no"), .say(two), .pause(1.5)])
    let text = t.host.text(0)
    print("     ", text)
    t.check(text.hasPrefix("Hi Sam, "), "a space follows what the person typed")
    t.check(t.host.deletes == 2, "only the person's own two deletes arrived")
    t.check(text.contains("over. no "), "the person's words are untouched")
    t.check(errors(text, "Hi Sam, \(one) no \(two)") <= 0.1, "words are right")
  }
  static func submit() async throws {
    let t = Trial("Return straight after speaking")
    try await t.run([.say(two), .pause(0.1), .key(13), .say(three), .pause(0.1), .key(13), .pause(1)])
    let text = t.host.text(0)
    print("     ", text.replacingOccurrences(of: "\n", with: "⏎"))
    let lines = text.components(separatedBy: "\n")
    t.check(lines.count == 3 && errors(lines[0], two) <= 0.15 && errors(lines[1], three) <= 0.15,
            "each line went out whole, before its Return")
    for (i, a) in t.host.arrivals.filter({ $0.1 == "\n" }).enumerated() where i < t.spokenEnd.count {
      let wait = a.0 - t.spokenEnd[i] - 0.1
      print(String(format: "      Return waited %.0f ms", wait * 1000))
      t.check(wait < 0.2, "Return is not held for long")
    }
  }
  static func click() async throws {
    let t = Trial("click into another field")
    try await t.run([.say(one), .pause(0.1), .click(1), .say(two), .pause(1.5)])
    print("     ", t.host.text(0), "|", t.host.text(1))
    t.check(errors(t.host.text(0), one) <= 0.15 && errors(t.host.text(1), two) <= 0.15,
            "words stay in the field they were spoken into")
  }
  static func stopping() async throws {
    let t = Trial("stop straight after speaking")
    try await t.run([.say(three), .stop, .say(one), .pause(1)])
    print("     ", t.host.text(0))
    t.check(errors(t.host.text(0), three) <= 0.15, "the last words arrive and nothing after them")
  }
  static func locking() async throws {
    let t = Trial("host locks", canLock: true)
    try await t.run([.say(one), .pause(0.8), .say(two), .lock, .pause(2)])
    print("     ", t.host.text(0), "|", t.notices)
    t.check(errors(t.host.text(0), one) <= 0.15 && t.notices == ["Dictation stopped: the computer is locked"] && !t.dictation.on,
            "unsent words are dropped")
  }
  static func silence() async throws {
    let t = Trial("silence")
    try await t.run([.pause(45)], speed: 20) // a busy computer loses some of it
    t.check(t.host.text(0).isEmpty && t.notices.count == 1 && !t.dictation.on, "stops itself, types nothing")
  }
  // End Session closes the microphone. The next session starts without it.
  static func ending() async throws {
    let t = Trial("end the session while dictating")
    loads = 1
    defer { loads = 0 }
    try await t.open([one])
    t.dictation.start()
    t.check(try await t.within(0.8) { t.dictation.listening && t.dictation.loading }, "it says that the computer loads it")
    t.check(try await t.within(5) { t.dictation.listening && !t.dictation.loading }, "it listens")
    t.audio.stop()
    t.check(!t.audio.hush && !t.dictation.on, "the microphone closes with it")
    try await t.close()
    try await t.open([one])
    try await t.say(one)
    try await Task.sleep(for: .seconds(1))
    t.check(!t.dictation.on && t.host.text(0).isEmpty, "the next session doesn't dictate by itself")
    try await t.close()
  }
  static func dropping() async throws {
    let t = Trial("the connection drops while dictating")
    try await t.open([one])
    t.dictation.start()
    t.check(try await t.within(5) { t.dictation.listening }, "it listens")
    try await t.close()
    try await t.open([one])
    try await t.say(one)
    try await Task.sleep(for: .seconds(1))
    t.check(!t.dictation.on && !t.audio.hush && t.host.text(0).isEmpty && t.notices == ["Dictation stopped: the connection ended"],
            "it stops, says so and stays off")
    try await t.close()
  }
  // The next session is there before anyone has heard that the last one ended.
  static func replacing() async throws {
    let t = Trial("another session under a dictation"), next = Trial("the next session")
    try await next.open([])
    try await t.open([one])
    t.dictation.start()
    t.check(try await t.within(5) { t.dictation.listening }, "it listens")
    try await t.close()
    t.check(t.audio.hush && !next.continues(t.audio), "it doesn't go on in the next one")
    try await t.close()
    t.check(!t.dictation.on && t.notices == ["Dictation stopped: the connection ended"], "it stops and says so")
    try await next.close()
  }
  // The microphone prompt, or another app, covers the stream.
  static func unseen() async throws {
    let t = Trial("nobody sees the stream")
    try await t.open([one, two])
    t.dictation.start()
    t.dictation.seen = false
    try await Task.sleep(for: .milliseconds(700))
    t.check(t.dictation.on && !t.dictation.listening && !t.audio.hush, "it waits with the microphone closed")
    t.audio.hear(clips[three]!.prefix(16000).flatMap { [Float](repeating: Float($0) / 32768, count: 3) })
    try await Task.sleep(for: .milliseconds(200))
    t.dictation.seen = true
    t.check(try await t.within(5) { t.dictation.listening } && t.host.text(0).isEmpty, "it starts once the stream is back")
    try await t.say(one)
    t.dictation.seen = false
    t.check(!t.dictation.on && !t.audio.hush, "it stops when the stream is covered")
    try await Task.sleep(for: .seconds(1))
    t.dictation.start()
    t.check(try await t.within(6) { !t.dictation.on } && t.notices == ["Dictation stopped: Laminar isn’t the active app"], "it gives up after a while")
    try await t.close()
  }
  // Sound the microphone already gave is still sent.
  static func clipping() async throws {
    let t = Trial("stop with sound still waiting")
    try await t.open([three])
    t.dictation.start()
    t.check(try await t.within(5) { t.dictation.listening }, "it listens")
    t.audio.hear(clips[three]!.prefix(32000).flatMap { [Float](repeating: Float($0) / 32768, count: 3) })
    t.dictation.stop()
    try await Task.sleep(for: .seconds(1.5))
    t.check(errors(t.host.text(0), three) <= (library == nil ? 0.15 : 0.5), "it is typed")
    try await t.close()
  }
  // Dictation alone never reaches the host as sound.
  static func alone() async throws {
    let t = Trial("dictating, forwarding off")
    try await t.run([.say(one), .pause(0.5), .say(two), .pause(1.5)])
    t.check(errors(t.host.text(0), one + " " + two) <= 0.1, "words are right")
    t.check(t.audio.micReady && t.decoded == 0 && t.voice.isEmpty, "no sound reached the host")
  }
  // Forwarding goes on and off in the middle; dictation doesn't notice.
  static func together() async throws {
    let t = Trial("dictating and forwarding")
    try await t.run([.say(one), .pause(1), .mic(true), .say(two), .pause(1), .mic(false), .say(three), .pause(1.5)])
    let text = t.host.text(0)
    print("     ", text)
    t.check(errors(text, [one, two, three].joined(separator: " ")) <= 0.1, "words are right")
    let (on, off) = (t.switched[0], t.switched[1])
    let heard = t.voice.filter { $0.level > 0.003 }
    t.check(!heard.isEmpty && heard.allSatisfy { $0.at > on && $0.at < off + 0.25 }, "sound reaches the host only while on")
    // Loudness over time matches what was said, allowing for the delay.
    let said = t.spoken.filter { $0.at >= on && $0.at < off }
    func match(_ delay: Double) -> Float {
      let pairs = said.map { s in
        (s.level, level(t.voice.filter { $0.at > s.at + delay - 0.05 && $0.at <= s.at + delay }.map(\.level)))
      }
      let dot = pairs.reduce(0) { $0 + $1.0 * $1.1 }
      return dot / max(1e-9, (pairs.reduce(0) { $0 + $1.0 * $1.0 } * pairs.reduce(0) { $0 + $1.1 * $1.1 }).squareRoot())
    }
    let best = stride(from: 0.0, to: 0.3, by: 0.01).map { ($0, match($0)) }.max { $0.1 < $1.1 }!
    print(String(format: "      loudness match %.3f", best.1))
    t.check(best.1 > 0.95, "the host hears what was said")
  }
  // A computer that says when its apps listen: the microphone opens for them
  // alone, closes with them, and never without the person's switch.
  static func onUse() async throws {
    let t = Trial("microphone for listening apps")
    t.tells = true
    let key = "mic.\(t.name)"
    UserDefaults.standard.removeObject(forKey: key)
    defer { UserDefaults.standard.removeObject(forKey: key) }
    var told: [Bool] = []
    t.audio.explain = { told.append($0) }
    // The room is never quiet here.
    let room = Task { @MainActor in
      while !Task.isCancelled {
        t.audio.hear((0..<480).map { 0.2 * sin(Float($0) * .pi / 60) })
        try await Task.sleep(for: .milliseconds(10))
      }
    }
    defer { room.cancel() }
    func opens() async throws -> Bool { try await t.within(2) { t.audio.open } }
    func closes() async throws -> Bool { try await t.within(2) { !t.audio.open } }
    func still(_ open: Bool, _ time: Double = 0.5) async throws -> Bool { try await !t.within(time) { t.audio.open != open } }

    try await t.open()
    t.check(t.audio.micReady && t.audio.icon == "mic.slash", "off at first")
    t.app = true
    t.check(try await still(false), "an app alone opens nothing")
    t.app = false
    try await Task.sleep(for: .milliseconds(200))
    t.audio.switchMic()
    t.check(try await still(false), "the switch alone opens nothing")
    t.check(t.audio.waiting && t.audio.icon == "mic" && told == [true], "it says that it waits")
    t.check(t.voice.isEmpty, "nothing reached the host")
    var slowest = 0.0
    for _ in 0..<3 {
      t.app = true
      t.check(try await opens() && t.audio.live && t.audio.icon == "mic.fill", "opens for an app, and shows it")
      t.check(try await t.within(2) { t.voice.contains { $0.level > 0.05 } }, "the app hears the voice")
      let end = seconds()
      t.app = false
      t.check(try await closes() && !t.audio.live, "closes when it stops")
      slowest = max(slowest, seconds() - end)
      try await Task.sleep(for: .milliseconds(400))
      t.voice = []
      t.check(try await still(false) && !t.voice.contains { $0.level > 0.003 }, "and nothing more is heard")
    }
    print(String(format: "      closed within %.0f ms", slowest * 1000))
    t.check(slowest < 0.25 && told == [true, false], "at once, and said so only the first time")
    // Off while an app listens.
    t.app = true
    t.check(try await opens(), "opens again")
    t.audio.switchMic()
    t.check(!t.audio.open && !t.audio.live, "the switch closes it while an app listens")
    t.audio.switchMic()
    t.check(t.audio.open, "and opens it")
    // Holding the button changes nothing without a listener.
    t.app = false
    t.check(try await closes(), "closed")
    t.audio.talk = true
    t.check(!t.audio.live, "holding the button opens nothing without an app")
    t.audio.talk = false
    // Nobody can say that the app stopped.
    t.app = true
    t.check(try await opens(), "opens")
    t.stall(4)
    t.check(try await t.within(2.6) { !t.audio.open }, "closes when this side's loop hangs")
    t.check(try await t.within(6) { t.audio.open }, "and opens once it goes on")
    t.hung = true
    t.check(try await t.within(5) { !t.audio.open }, "closes when the computer goes silent")
    t.hung = false
    t.check(try await t.within(5) { t.audio.open }, "and opens when it is back")
    // The session ends as Link ends it: first here, then on the worker.
    t.audio.stop()
    t.check(!t.audio.open && !t.audio.mic, "closes with the session")
    t.check(try await still(false), "and stays closed")
    try await t.close()
    // The next session remembers, and another computer knows nothing of it.
    t.app = false
    try await t.open()
    t.check(try await t.within(1) { t.audio.waiting } && !t.audio.open, "the switch is remembered, and waits")
    t.app = true
    t.check(try await opens(), "and opens for an app")
    t.audio.stop()
    t.audio.computer = { "another computer" }
    t.audio.begin()
    t.check(try await still(false) && !t.audio.mic, "not for another computer")
    t.audio.stop()
    try await t.close()
    // The same computer comes back with a host from before, which can't tell
    // (and here nobody ended the session before it).
    t.audio.computer = { t.name }
    try await t.open()
    t.check(try await opens(), "open for an app once more")
    try await t.close()
    t.tells = false
    t.voice = []
    try await t.open()
    t.check(try await t.within(2) { t.audio.micReady } && UserDefaults.standard.bool(forKey: key), "back with an older host, the yes still saved")
    t.check(try await still(false, 1) && !t.audio.mic, "the switch starts off there")
    t.check(!t.voice.contains { $0.level > 0.003 }, "and it hears nothing")
    t.audio.switchMic()
    t.check(try await opens(), "switched on there, it opens at once")
    t.audio.stop()
    t.check(UserDefaults.standard.bool(forKey: key), "and the saved yes is untouched")
    try await t.close()
  }
  static func main() async throws {
    // This program is also the recognizer it starts, as a host is.
    let done = live_recognize()
    if done >= 0 { exit(done) }
    setvbuf(stdout, nil, _IOLBF, 0)
    _ = NSApplication.shared
    NSApp.setActivationPolicy(.prohibited)
    // Made first: waiting for it later would hold up every trial's clock.
    for words in [one, two, three] { clips[words] = speech(words) }
    try await withThrowingTaskGroup(of: Void.self) { group in
      for test in [plain, typing, submit, click, stopping, locking, silence, alone, together, ending, dropping, replacing, unseen, clipping, onUse] {
        group.addTask { try await test() }
        // One model at a time, as on a real host.
        if library != nil { try await group.next() }
      }
      try await group.waitForAll()
    }
    print(failures == 0 ? "Dictation passed" : "Dictation FAILED \(failures)")
    exit(failures == 0 ? 0 : 1)
  }
}
