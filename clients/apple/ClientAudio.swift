import AVFoundation
import SwiftUI

// The session worker alone enters Rust. Neither device callback waits on the
// network or the display lock. Limit backlog on both sides of the engine.
private final class AudioQueue: @unchecked Sendable {
  let lock = NSLock()
  // Live voice is worthless late, so its queue is short. Dictation wants all of it.
  private var input: [Float]
  private let most: Int
  init(keepAll: Bool = false) {
    input = [Float](repeating: 0, count: keepAll ? 96000 : 4800)
    most = keepAll ? .max : 2880
  }
  private var filled = 0
  var converter: AVAudioConverter?
  var play = false
  private var playback = [Float](repeating: 0, count: 480 * 2 * 12)
  private var head = 0, tail = 0
  #if AUDIO_TEST
  nonisolated(unsafe) static var refused = 0
  #endif
  /// For the devices. The worker holds the lock for microseconds, and a piece
  /// refused for that is 10 ms of sound lost: ask again for a moment, never wait.
  private func enter() -> Bool {
    for _ in 0..<2000 where lock.try() { return true }
    #if AUDIO_TEST
    Self.refused += 1
    #endif
    return false
  }
  // Copy one mono channel from the input callback, without allocating or
  // waiting for the worker. Conversion for non-48 kHz routes happens on take.
  func offer(_ data: UnsafePointer<Float>, _ frames: Int, stride: Int = 1) {
    guard frames <= input.count, enter() else { return }
    defer { lock.unlock() }
    if filled + frames > input.count { filled = 0 }
    for i in 0..<frames { input[filled + i] = data[i * stride] }
    filled += frames
  }
  func take() -> [Float] {
    let raw: [Float] = lock.withLock {
      guard filled > 0 else { return [] }
      defer { filled = 0 }
      return Array(input.prefix(filled))
    }
    guard !raw.isEmpty, let converter else { return raw }
    let format = converter.inputFormat
    let size = AVAudioFrameCount(ceil(Double(raw.count) * 48000 / format.sampleRate)) + 32
    guard
      let src = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(raw.count)),
      let out = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: size)
    else { return [] }
    src.frameLength = src.frameCapacity
    src.floatChannelData![0].update(from: raw, count: raw.count)
    var supplied = false
    var problem: NSError?
    let status = converter.convert(to: out, error: &problem) { _, flag in
      if supplied {
        flag.pointee = .noDataNow
        return nil
      }
      flag.pointee = .haveData
      supplied = true
      return src
    }
    guard status != .error, let samples = out.floatChannelData?[0] else { return [] }
    return Array(UnsafeBufferPointer(start: samples, count: Int(out.frameLength)).suffix(most))
  }
  /// In frames.
  var waiting: Int { lock.withLock { (head - tail) / 2 } }
  func enqueue(_ pcm: [Float]) {
    lock.withLock {
      for v in pcm {
        playback[head % playback.count] = v
        head += 1
      }
    }
  }
  func read(_ frames: Int, _ buffers: UnsafeMutableAudioBufferListPointer) {
    for buf in buffers { if let data = buf.mData { memset(data, 0, Int(buf.mDataByteSize)) } }
    guard buffers.count == 2, enter() else { return }
    defer { lock.unlock() }
    let count = min(frames, (head - tail) / 2)
    for ch in 0..<2 {
      guard let p = buffers[ch].mData?.assumingMemoryBound(to: Float.self) else { continue }
      for i in 0..<count { p[i] = playback[(tail + 2 * i + ch) % playback.count] }
    }
    tail += count * 2
  }
}

private extension AVAudioEngine {
  func wire(_ source: AVAudioNode, to destination: AVAudioNode, format: AVAudioFormat) throws {
    if #available(iOS 27, tvOS 27, macOS 27, *) {
      try connectNode(source, to: destination, format: format)
    } else {
      connect(source, to: destination, format: format)
    }
  }
}

final class ClientAudio: NSObject, ObservableObject, @unchecked Sendable {
  /// The person's switch. See `live` for whether the microphone is open.
  @Published var mic = false { didSet { tellSwitch() } }
  @Published var talk = false { didSet { tellSwitch() } }
  /// Whether an app on the computer listens to this voice, as live_mic_use
  /// tells it: 1, 0, or -1 when the computer can't tell. -2 until it has.
  @Published private var use: Int32 = -2
  private var front = true
  #if os(macOS)
  func inFront(_ value: Bool) {
    guard value != front else { return }
    let was = live
    objectWillChange.send()
    front = value
    tellSwitch()
    if was != live { configure() }
    if live && use == 1 { watch() }
  }
  #endif
  /// The computer's apps get this microphone now. Where the computer can tell,
  /// only while one of them listens, whatever the switches say.
  var live: Bool { front && (mic || talk) && use != 0 && use != -2 }
  /// Switched on, and closed until an app there listens.
  var waiting: Bool { mic && !live }
  var icon: String { live ? "mic.fill" : mic ? "mic" : "mic.slash" }
  // The switch is kept for each computer that can tell: a standing yes.
  /// The connected computer, nil before it is saved.
  var computer: () -> String? = { nil }
  private var asked: Bool {
    get { computer().map { UserDefaults.standard.bool(forKey: "mic.\($0)") } ?? false }
    set { if let id = computer() { UserDefaults.standard.set(newValue, forKey: "mic.\(id)") } }
  }
  /// True when the switch goes on and the microphone waits for an app, false
  /// when an app opens it for the first time in a session.
  var explain: (Bool) -> Void = { _ in }
  private var explained = false
  // On the worker and read here, under `state`: what was last told, and when.
  private var told: Int32 = -2, pumped: UInt64 = 0
  private var switched = false  // the switches, for the worker to tell the host
  private func tellSwitch() { state.withLock { switched = front && (mic || talk) } }
  private var watching = false
  private var running = false  // between begin and stop

  /// A session began.
  func begin() {
    explained = false
    running = true
    use = -2
    // A switch left on was a yes to the last session's computer. This one may
    // not tell when its apps listen, and would open the microphone at once.
    mic = false
    talk = false
    state.withLock { told = -2 }
    configure()
  }
  /// The microphone button and its key.
  func switchMic() {
    guard micReady || mic else { return }
    let was = live
    mic.toggle()
    if use >= 0 {
      asked = mic
      if mic && !live {
        explain(true)
        #if !AUDIO_TEST && !os(tvOS)
        // Ask now, while the person is here, not when some app starts.
        if AVAudioApplication.shared.recordPermission != .granted {
          AVAudioApplication.requestRecordPermission { allowed in
            DispatchQueue.main.async { if !allowed { self.refused() } }
          }
        }
        #endif
      }
    }
    if live != was { configure() }
  }
  /// Why there is nothing to hear, in the words every viewer has for it. Only
  /// looks: no microphone opens, and the system asks nobody.
  static var lacking: String? {
    #if os(macOS)
    var device = AudioObjectID(kAudioObjectUnknown), size = UInt32(MemoryLayout<AudioObjectID>.size)
    var input = AudioObjectPropertyAddress(
      mSelector: kAudioHardwarePropertyDefaultInputDevice, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &input, 0, nil, &size, &device)
    let any = device != kAudioObjectUnknown
    #else
    let any = AVAudioSession.sharedInstance().isInputAvailable
    #endif
    guard any else { return T("No microphone found.") }
    return AVAudioApplication.shared.recordPermission == .denied ? noAccess : nil
  }
  private static let noAccess = T("Allow microphone access in Settings.")
  private func refused() {
    asked = false
    fail(Self.noAccess)
    configure()
  }
  // On the main thread, when it changed and at a session's start.
  private func apps(_ now: Int32) {
    guard running else { return }  // the last session's
    let was = live
    if use == -2 && now >= 0 && asked { mic = true }
    use = now
    guard live != was else { return }
    configure()
    guard live, use == 1 else { return }
    if !explained { explain(false) }
    explained = true
    watch()
  }
  // The word that an app stopped comes through the session's loop. If that
  // hangs or is gone, nobody could tell: close.
  private func watch() {
    guard !watching else { return }
    watching = true
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
      self.watching = false
      guard self.live, self.use == 1 else { return }
      let silent = self.state.withLock { () -> Bool in
        guard DispatchTime.now().uptimeNanoseconds > self.pumped + 1_500_000_000 else { return false }
        self.told = 0
        return true
      }
      if silent { self.apps(0) } else { self.watch() }
    }
  }
  /// The computer's sound plays here. Each session starts with the choice
  /// saved for its computer (Link.soundHere), on unless turned off.
  @Published var listen = false
  @Published var error = ""
  /// The connected computer has a virtual microphone for this voice.
  @Published private(set) var micReady = false
  /// Pictures of the controls without a computer show the mic as ready.
  func previewReady(_ use: Int32 = -1, ready: Bool = true) {
    micReady = ready
    self.use = use
  }
  private var ready = false
  enum Heard: Int32 { case offered = -1, withdrawn = -2, preparing = 1, listening = 2, off = 3 }
  // Always on the main thread. Set once by the owner, before first use.
  var dictation: (Heard, String) -> Void = { _, _ in }
  // While dictating, the host is silent so the microphone can't hear it.
  private(set) var hush = false
  func dictate(_ on: Bool) {
    guard hush != on else { return }
    state.withLock { hush = on }
    configure()
  }
  // The microphone can't be used, now or any longer.
  private func fail(_ why: String) {
    mic = false
    talk = false
    if hush { dictation(.off, why) } else { error = why }
  }
  private var dictates = false, saying = false
  // The session changed under a dictation: wait until it is switched off here.
  private var stale = false
  private var session: OpaquePointer?
  private var engine: AVAudioEngine?
  private let setup = DispatchQueue(label: "in.kix.laminar.audio-setup", qos: .userInitiated)
  private var generation = 0
  private var opening = false  // asked for, not there yet
  private let state = NSLock()
  private var queues: AudioQueue?
  private var muted = true
  private var interrupted = false
  private var asking = false
  private var receiving = false  // there was sound while it plays here
  #if AUDIO_TEST
  nonisolated(unsafe) static var echoes = false
  #elseif os(iOS)
  private static let echoes = true
  #else
  private static let echoes = false
  #endif
  private var lastDecoded: UInt64 = 0
  private var lastSound: UInt64 = 0
  private var playing = false
  private var next: UInt64 = 0
  private var lastQueue: AudioQueue?
  private var stereo = [Float](repeating: 0, count: 960)
  #if FIXTURE && targetEnvironment(simulator)
    private var fixture: Fixture?
  #endif

  override init() {
    super.init()
    #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--audio-test"),
        argument("--connect")?.hasPrefix("127.0.0.1:") == true
      {
        fixture = try! Fixture()
        queues = AudioQueue()
        queues?.play = true
        muted = false
        return
      }
    #endif
    #if !os(macOS)
    let center = NotificationCenter.default
    center.addObserver(
      self, selector: #selector(route), name: AVAudioSession.routeChangeNotification, object: nil)
    if #available(iOS 27, tvOS 27, *) {
      center.addObserver(
        self, selector: #selector(inactive), name: AVAudioSession.didBecomeInactiveNotification,
        object: nil)
      center.addObserver(
        self, selector: #selector(resume), name: AVAudioSession.resumptionRecommendationNotification,
        object: nil)
    } else {
      center.addObserver(
        self, selector: #selector(interruption), name: AVAudioSession.interruptionNotification, object: nil)
    }
    center.addObserver(
      self, selector: #selector(reset), name: AVAudioSession.mediaServicesWereResetNotification,
      object: nil)
    #else
    NotificationCenter.default.addObserver(
      self, selector: #selector(changed), name: .AVAudioEngineConfigurationChange, object: nil)
    #endif
  }

  #if os(macOS)
  // Plugging in a headset stops the engine. Open the new device and go on.
  @objc private func changed(_ note: Notification) {
    let old = note.object as AnyObject
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
      if let engine = self.engine, engine === old { self.configure() }
    }
  }
  #else
  @objc private func reset() { DispatchQueue.main.async { self.configure() } }
  @objc private func route(_ note: Notification) {
    guard let n = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
      let reason = AVAudioSession.RouteChangeReason(rawValue: n),
      reason != .categoryChange && reason != .override
    else { return }
    DispatchQueue.main.async { if self.engine != nil { self.configure() } }
  }
  @objc private func interruption(_ note: Notification) {
    guard let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt else { return }
    switch AVAudioSession.InterruptionType(rawValue: type) {
    case .began:
      // Only system interruptions. Suspension hasn't sent one since iOS 16.
      beginInterruption()
    case .ended:
      let options = note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
      endInterruption(AVAudioSession.InterruptionOptions(rawValue: options).contains(.shouldResume))
    default: break
    }
  }
  @available(iOS 27, tvOS 27, *)
  @objc private func inactive(_ note: Notification) {
    guard
      let context = note.userInfo?[AVAudioSession.deactivationContextKey]
        as? AVAudioSession.DeactivationContext,
      context.source == .system
    else { return }
    beginInterruption()
  }
  private func beginInterruption() {
    DispatchQueue.main.async {
      self.interrupted = true
      self.talk = false
      if self.hush { self.dictation(.off, T("Dictation stopped: another app is using the microphone")) }
      self.configure()
    }
  }
  @available(iOS 27, tvOS 27, *)
  @objc private func resume(_ note: Notification) {
    guard
      let context = note.userInfo?[AVAudioSession.resumptionContextKey]
        as? AVAudioSession.ResumptionContext
    else { return }
    endInterruption(context.recommendation == .shouldResume)
  }
  private func endInterruption(_ shouldResume: Bool) {
    DispatchQueue.main.async {
      self.interrupted = false
      // Without the system's go-ahead another app keeps the sound for now:
      // try again when Laminar is in front (foreground), never give it up.
      if shouldResume { self.configure() }
    }
  }

  #endif
  /// Laminar is in front again: sound that a call or another app took comes back.
  func foreground() {
    if listen && engine == nil && !opening { configure() }
  }
  func stop() {
    if hush { dictation(.off, "") } // or the microphone opens again below
    receiving = false
    mic = false
    talk = false
    listen = false
    running = false
    use = -2
    configure()
  }
  func configure() {
    #if FIXTURE && targetEnvironment(simulator)
      if fixture != nil { return }
    #endif
    if !listen { receiving = false }
    #if !os(macOS)
    let session = AVAudioSession.sharedInstance()
    let wasActive = engine != nil
    #endif
    state.withLock {
      queues = nil
      muted = true
    }
    // Starting and stopping audio can block for seconds if the system's
    // audio service hangs: do it on its own queue, never the main thread,
    // so the picture and the controls keep going. Each call supersedes the
    // last; a result that arrives late is dropped.
    let old = engine
    engine = nil
    opening = false
    generation += 1
    let gen = generation
    setup.async { old?.stop() }
    let voice = live, record = voice || hush
    guard !interrupted, record || listen else {
      #if !os(macOS)
      setup.async { if wasActive { try? session.setActive(false, options: .notifyOthersOnDeactivation) } }
      #endif
      return
    }
    #if AUDIO_TEST
      // Sound comes from `hear`. No device is opened and no permission asked.
      let queue = AudioQueue(keepAll: hush)
      queue.play = listen
      let there = { [self] in
        guard gen == generation else { return }
        state.withLock {
          queues = queue
          muted = !voice
        }
      }
      if Self.openTakes == 0 { there() } else { DispatchQueue.main.asyncAfter(deadline: .now() + Self.openTakes, execute: there) }
    #else
    #if !os(tvOS)
    if record && AVAudioApplication.shared.recordPermission != .granted {
      guard !asking else { return }
      asking = true
      AVAudioApplication.requestRecordPermission { allowed in
        DispatchQueue.main.async {
          self.asking = false
          if allowed { self.configure() } else { self.refused() }
        }
      }
      return
    }
    #endif
    let listen = listen, receiving = receiving, hush = hush
    opening = true
    setup.async { [self] in
      let audio = AVAudioEngine()
      let queue = AudioQueue(keepAll: hush)
      queue.play = listen
      do {
        #if os(iOS)
        if record {
          try session.setCategory(
            .playAndRecord, mode: .default,
            options: [.defaultToSpeaker, .allowBluetoothHFP, .allowBluetoothA2DP])
        } else {
          try session.setCategory(.playback, mode: .default)
        }
        try session.setPreferredSampleRate(48000)
        try session.setPreferredIOBufferDuration(0.01)
        try session.setActive(true)
        #elseif os(tvOS)
        try session.setCategory(.playback)
        try session.setActive(true)
        #endif
        if record {
          let node = audio.inputNode
          #if os(iOS)
          if listen && receiving && !hush
            && session.currentRoute.outputs.contains(where: { $0.portType == .builtInSpeaker })
          {
            try node.setVoiceProcessingEnabled(true)
          }
          #endif
          let format = node.outputFormat(forBus: 0)
          guard format.sampleRate > 0, format.channelCount > 0,
            format.commonFormat == .pcmFormatFloat32
          else { throw CocoaError(.featureUnsupported) }
          if format.sampleRate != 48000 {
            guard
              let src = AVAudioFormat(standardFormatWithSampleRate: format.sampleRate, channels: 1),
              let dst = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1),
              let converter = AVAudioConverter(from: src, to: dst)
            else { throw CocoaError(.featureUnsupported) }
            queue.converter = converter
          }
          let stride = format.isInterleaved ? Int(format.channelCount) : 1
          let sink = AVAudioSinkNode { _, frames, list in
            if let data = list.pointee.mBuffers.mData {
              queue.offer(data.assumingMemoryBound(to: Float.self), Int(frames), stride: stride)
            }
            return noErr
          }
          audio.attach(sink)
          try audio.wire(node, to: sink, format: format)
        }
        if listen {
          let fmt = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
          let source = AVAudioSourceNode(format: fmt) { _, _, count, list in
            queue.read(Int(count), UnsafeMutableAudioBufferListPointer(list))
            return noErr
          }
          audio.attach(source)
          try audio.wire(source, to: audio.mainMixerNode, format: fmt)
          #if FIXTURE && targetEnvironment(simulator)
          if CommandLine.arguments.contains("--sound-log") { soundLog(audio.mainMixerNode) }
          #endif
        }
        try audio.start()
        DispatchQueue.main.async {
          guard gen == self.generation else {
            // Nothing else is open or opening: give the audio session back.
            let idle = self.engine == nil && !self.opening
            self.setup.async {
              audio.stop()
              #if !os(macOS)
              if idle { try? session.setActive(false, options: .notifyOthersOnDeactivation) }
              #endif
            }
            return
          }
          self.opening = false
          self.state.withLock {
            self.queues = queue
            self.muted = !voice
          }
          self.engine = audio
          self.error = ""
        }
      } catch {
        audio.stop()
        #if !os(macOS)
        try? session.setActive(false, options: .notifyOthersOnDeactivation)
        #endif
        let reason = error.localizedDescription
        DispatchQueue.main.async {
          guard gen == self.generation else { return }
          self.opening = false
          // listen stays: the next time Laminar is in front it tries again.
          self.fail(reason)
        }
      }
    }
    #endif
  }
  #if AUDIO_TEST
  var open: Bool { state.withLock { queues != nil } }
  /// How long a device takes to open, and how often one was opened.
  nonisolated(unsafe) static var openTakes = 0.0
  var openings: Int { generation }
  /// Pieces of 10 ms that a device could not hand over or take.
  static var refused: Int { AudioQueue.refused }
  func hear(_ pcm: [Float]) { state.withLock { queues }?.offer(pcm, pcm.count) }
  /// What the speakers would take now.
  func played(_ out: AVAudioPCMBuffer) {
    state.withLock { queues }?.read(Int(out.frameLength), UnsafeMutableAudioBufferListPointer(out.mutableAudioBufferList))
  }
  #endif

  private func tell(_ what: Heard, _ text: String = "") {
    DispatchQueue.main.async { self.dictation(what, text) }
  }
  private func dictate(_ handle: OpaquePointer, _ wanted: Bool, _ open: Bool) {
    if handle != session {
      session = handle
      stale = wanted
      if wanted { tell(.off, T("Dictation stopped: the connection ended")) }
      saying = false
    }
    stale = stale && wanted
    let wanted = wanted && !stale
    let offered = live_dictation(handle, -1) == 1
    if offered != dictates {
      dictates = offered
      tell(offered ? .offered : .withdrawn)
    }
    guard offered else { return }
    // The host starts listening once the microphone is open.
    if saying != wanted && (open || !wanted) {
      if !wanted, let rest = lastQueue?.take() { say(handle, rest) } // the end of the last word
      saying = wanted
      _ = live_dictate(handle, wanted ? 1 : 0)
    }
    var text = [CChar](repeating: 0, count: 1024)
    guard let state = Heard(rawValue: live_heard(handle, &text)) else { return }
    let words = String(cString: text)
    // After the person stopped, only why their words were lost.
    guard saying || state == .off && !words.isEmpty else { return }
    if state == .off { saying = false }
    tell(state, words)
  }
  private func say(_ handle: OpaquePointer, _ pcm: [Float]) {
    let heard = pcm.withUnsafeBufferPointer { all in
      stride(from: 0, to: all.count, by: 4800).allSatisfy {
        live_say(handle, all.baseAddress! + $0, min(4800, all.count - $0)) != 0
      }
    }
    if heard { return }
    // It ended there. A new session may even have the address of the last one.
    var text = [CChar](repeating: 0, count: 1024)
    let why = live_heard(handle, &text) == Heard.off.rawValue ? String(cString: text) : T("Dictation stopped: the connection ended")
    (saying, stale) = (false, true)
    tell(.off, why)
  }
  func pump(_ handle: OpaquePointer) {
    let (queue, mute, dictating, on) = state.withLock { (queues, muted, hush, switched) }
    dictate(handle, dictating, queue != nil)
    let takes = live_microphone(handle, on ? 1 : 0) == 1
    if takes != ready {
      ready = takes
      DispatchQueue.main.async {
        self.micReady = takes
        if !takes && (self.mic || self.talk) {
          self.mic = false
          self.talk = false
          self.configure()
        }
      }
    }
    let listening = live_mic_use(handle, -1)
    let news = state.withLock {
      pumped = DispatchTime.now().uptimeNanoseconds
      defer { told = listening }
      return told != listening
    }
    if news { DispatchQueue.main.async { self.apps(listening) } }
    if queue !== lastQueue {
      let enabled = queue?.play == true
      guard live_audio_route(handle, enabled ? 1 : 0) > 0 else { return }
      if !enabled {
        playing = false
        lastSound = 0
        lastDecoded = 0
      }
      lastQueue = queue
      next = 0
    }
    guard let queue else { return }
    let now = DispatchTime.now().uptimeNanoseconds
    #if FIXTURE && targetEnvironment(simulator)
      fixture?.feed(now, queue)
    #endif
    if !mute || saying {
      let pcm = queue.take()
      if !mute && !pcm.isEmpty {
        let recent = Array(pcm.suffix(2880))
        #if os(macOS)
        // Focus may have moved while the worker was taking this buffer.
        state.withLock {
          if switched && queues === queue { _ = live_capture(handle, recent, recent.count) }
        }
        #else
        _ = live_capture(handle, recent, recent.count)
        #endif
      }
      // The same sound, on its own path: the host's virtual microphone never gets this copy.
      if saying { say(handle, pcm) }
    }
    guard now >= next else { return }
    next = now + 2_000_000
    guard queue.play else { return }
    // More than 20 ms while pictures hold this loop up.
    let ahead = Int(live_sound_ahead(handle, 0)) * 48
    while queue.waiting < ahead {
      var stamp = AudioStamp()
      guard live_render(handle, &stereo, &stamp) == 1 else { break }
      queue.enqueue(dictating ? [Float](repeating: 0, count: stereo.count) : stereo)
      if stamp.decoded != lastDecoded {
        lastDecoded = stamp.decoded
        lastSound = now
      }
      let recent = now - lastSound < 300_000_000
      if recent != playing {
        playing = recent
        DispatchQueue.main.async {
          // An iPhone's microphone takes the speaker's echo out once there is
          // sound, and has to open again for that. Only once: opening again
          // makes a pause, and the sound after it begins anew.
          guard Self.echoes, recent, !self.receiving, self.listen else { return }
          self.receiving = true
          if self.live { self.configure() }
        }
      }
    }
  }
}

  #if FIXTURE && targetEnvironment(simulator)
  /// What goes to the speaker, for sound_test.sh: the loudest sample of each buffer.
  private func soundLog(_ mixer: AVAudioMixerNode) {
    mixer.installTap(onBus: 0, bufferSize: 4800, format: nil) { buffer, _ in
      guard let data = buffer.floatChannelData else { return }
      let loudest = (0..<Int(buffer.frameLength)).reduce(Float(0)) { max($0, abs(data[0][$1])) }
      fputs("sound,\(buffer.frameLength),\(loudest)\n", stderr)
    }
  }
  // A file clock replaces the ADC and DAC. Never activate an audio session.
  private final class Fixture {
    var epoch: UInt64 = 0
    var index = 0
    var data: [Float]
    let dir = URL.documentsDirectory
    var down = Data()
    var saved = false
    init() throws {
      let file = try AVAudioFile(forReading: dir.appendingPathComponent("source.wav"))
      let buffer = AVAudioPCMBuffer(
        pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length))!
      try file.read(into: buffer)
      precondition(
        file.processingFormat.sampleRate == 48000 && file.processingFormat.channelCount == 1)
      data = Array(
        UnsafeBufferPointer(start: buffer.floatChannelData![0], count: Int(buffer.frameLength)))
      data += Array(repeating: 0, count: 1920)
    }
    func feed(_ now: UInt64, _ queue: AudioQueue) {
      if epoch == 0 {
        epoch = now
        try! String(epoch).write(
          to: dir.appendingPathComponent("epoch.txt"), atomically: true, encoding: .utf8)
      }
      if now >= epoch + UInt64(index / 480 + 1) * 10_000_000 {
        if index + 480 <= data.count {
          data.withUnsafeBufferPointer { queue.offer($0.baseAddress! + index, 480) }
        }
        index += 480
        // Consume stereo at the same simulated hardware clock.
        if queue.waiting >= 960 {
          let fmt = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 2)!
          let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: 480)!
          buf.frameLength = 480
          queue.read(480, UnsafeMutableAudioBufferListPointer(buf.mutableAudioBufferList))
          if !saved {
            var output = [Float](repeating: 0, count: 960)
            for i in 0..<480 {
              output[2 * i] = buf.floatChannelData![0][i]
              output[2 * i + 1] = buf.floatChannelData![1][i]
            }
            output.withUnsafeBytes { down.append(contentsOf: $0) }
          }
        }
        if index > data.count + 14400 && !saved {
          try! down.write(to: dir.appendingPathComponent("down.f32"), options: .atomic)
          saved = true
        }
      }
    }
  }
  #endif

#if !os(tvOS)
// Shown over the picture while the microphone is live, menu open or not.
struct MicBadge: View {
  @ObservedObject var audio: ClientAudio
  var body: some View {
    if audio.live {
      Image(systemName: "mic.fill").font(.system(size: 10, weight: .semibold))
        .foregroundStyle(Color.mist).frame(width: 20, height: 20)
        .background(Color.coral, in: Circle()).overlay { Circle().stroke(Color.overlayStrong, lineWidth: 1) }
        .allowsHitTesting(false).accessibilityLabel(T("Microphone on"))
    }
  }
}

struct AudioControls: View {
  @ObservedObject var audio: ClientAudio
  /// Set for the stream's one-tap row: a smaller icon in a circle this wide.
  var compact: CGFloat? = nil
  @GestureState private var talking = false

  var body: some View {
    let on = audio.live
    Label(T("Microphone"), systemImage: audio.icon)
      #if os(iOS)
      .labelStyle(.iconOnly).font(compact == nil ? nil : .system(size: 17, weight: .semibold))
      .frame(width: compact ?? 44, height: compact ?? 44)
      #else
      .frame(height: 32).padding(.horizontal, 8)
      #endif
      .foregroundStyle(on ? Color.coral : .mist).opacity(audio.micReady ? 1 : 0.4).contentShape(Rectangle())
      .gesture(LongPressGesture(minimumDuration: 0.3).sequenced(before: DragGesture(minimumDistance: 0))
        .updating($talking) { phase, held, _ in if case .second(true, _) = phase { held = true } }
        .exclusively(before: TapGesture().onEnded(audio.switchMic)))
      .onChange(of: talking) { hold(talking) }.onDisappear { hold(false) }
      .accessibilityAddTraits(.isButton).accessibilityAction { audio.switchMic() }
      .accessibilityValue(on ? T("On") : audio.waiting ? T("Waiting for an app") : T("Off")).help(audio.micReady ? T("Turn the microphone on or off, or hold to talk") : T("Virtual microphone isn’t set up on the computer"))
  }
  private func hold(_ value: Bool) {
    guard audio.talk != value, audio.micReady || !value else { return }
    let was = audio.live
    audio.talk = value
    if audio.live != was { audio.configure() }
  }
}
#endif
