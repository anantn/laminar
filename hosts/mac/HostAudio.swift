import AVFoundation
import ScreenCaptureKit

final class HostAudio: NSObject, SCStreamOutput, @unchecked Sendable {
  private let lock = NSLock()
  private var sharing = true
  func share(_ enabled: Bool) {
    lock.withLock {
      sharing = enabled
      if !enabled { stereo.removeAll() }
    }
  }
  private var stereo = [Float]()
  private var mic: MicFeed?
  private var use: MicUse?
  private let input = InputSwitch()
  // Capture that brings nothing is dead: macOS sends silence too. It dies when
  // the audio daemon restarts, while the picture carries on.
  private var stream: SCStream?
  private weak var picture: SCStream?
  private var filter: SCContentFilter?
  private var heard: UInt64 = 0, patience: UInt64 = 3_000_000_000
  private var ended = false
  private var deadline: UInt64 = 0
  private var samples = [Float](repeating: 0, count: 480)

  func configure(_ config: SCStreamConfiguration) {
    mic = MicFeed()
    if !flags.contains("--no-audio") { capture(config) }
  }
  private func capture(_ config: SCStreamConfiguration) {
    config.capturesAudio = true
    config.excludesCurrentProcessAudio = true
    config.sampleRate = 48000
    config.channelCount = 2
  }

  func attach(_ stream: SCStream, _ filter: SCContentFilter) throws {
    if !flags.contains("--no-audio") {
      (self.stream, picture, self.filter) = (stream, stream, filter)
      heard = DispatchTime.now().uptimeNanoseconds
      try stream.addStreamOutput(
        self, type: .audio, sampleHandlerQueue: DispatchQueue(label: "sound"))
    }
  }

  func stream(
    _ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType
  ) {
    guard type == .audio else { return }
    let wanted = lock.withLock {
      guard stream === self.stream else { return false }
      heard = DispatchTime.now().uptimeNanoseconds
      patience = 3_000_000_000
      return sharing
    }
    if wanted { consume(sample) }
  }

  // Sound gets a capture of its own, so the picture never stops for it.
  private func watch(_ now: UInt64) {
    let lost = lock.withLock { () -> (SCStream, SCContentFilter)? in
      if deadline == 0 { heard = now }  // The session starts here.
      guard !ended, let stream, let filter, now > heard + patience else { return nil }
      heard = now
      patience = min(patience * 2, 60_000_000_000)
      return (stream, filter)
    }
    guard let (old, filter) = lost else { return }
    print("Sound capture stopped, starting it again")
    let config = SCStreamConfiguration()
    (config.width, config.height) = (2, 2)
    config.minimumFrameInterval = CMTime(value: 1, timescale: 1)
    config.showsCursor = false
    capture(config)
    let next = SCStream(filter: filter, configuration: config, delegate: nil)
    Task {
      do {
        try next.addStreamOutput(
          self, type: .audio, sampleHandlerQueue: DispatchQueue(label: "sound"))
        try await next.startCapture()
      } catch {
        print("Sound capture failed", error)
        return
      }
      let used = lock.withLock {
        guard !ended, stream === old else { return false }
        stream = next
        heard = DispatchTime.now().uptimeNanoseconds
        return true
      }
      await release(used ? old : next)
    }
  }
  private func release(_ stream: SCStream) async {
    try? stream.removeStreamOutput(self, type: .audio)
    if stream !== picture { try? await stream.stopCapture() }
  }
  func stop() async {
    input.end()
    let last = lock.withLock {
      ended = true
      return stream
    }
    if let last { await release(last) }
  }

  private func consume(_ sample: CMSampleBuffer) {
    guard sample.isValid, sample.numSamples > 0,
      let fmt = sample.formatDescription?.audioStreamBasicDescription,
      fmt.mFormatID == kAudioFormatLinearPCM, fmt.mSampleRate == 48000,
      fmt.mFormatFlags & kAudioFormatFlagIsFloat != 0, fmt.mBitsPerChannel == 32,
      fmt.mChannelsPerFrame == 2
    else { return }
    try? sample.withAudioBufferList { list, _ in
      let frames = sample.numSamples
      var pcm = [Float](repeating: 0, count: frames * 2)
      guard list.count == 2 || list.count == 1 else { return }
      for i in 0..<list.count {
        let count = pcm.count / list.count
        guard let ptr = list[i].mData, list[i].mDataByteSize >= count * 4 else { return }
        let src = ptr.assumingMemoryBound(to: Float.self)
        for j in 0..<count { pcm[j * list.count + i] = src[j] }
      }
      enqueue(pcm)
    }
  }

  private var logged = 0
  private func enqueue(_ pcm: [Float]) {
    // A level line every ~10 s shows whether system audio reaches capture.
    if logged % 1000 == 0 { note("audio capture peak", pcm.map(abs).max() ?? 0) }
    logged += 1
    lock.withLock {
      guard sharing else { return }
      stereo.append(contentsOf: pcm)
      // The newest 160 ms, as much as the session keeps for a busy moment.
      if stereo.count > 15360 { stereo.removeFirst(stereo.count - 15360) }
    }
  }

  // The viewer's voice. The session loop also compresses the pictures, and one
  // block of 10 ms for each of its rounds was too few when a picture took
  // longer: on 25 Dec 2026, with 21 ms for each of 47 pictures a second, half
  // the voice was lost. So keep as much ready as those rounds need.
  private func voice(_ handle: OpaquePointer, _ now: UInt64) {
    guard let mic, now >= topUp + 2_000_000 else { return }
    topUp = now
    let ahead = Int(live_sound_ahead(handle, 0)) * 48
    if now > due + 250_000_000 { due = now }
    while true {
      if let ready = mic.waiting(at: now) {
        guard ready < ahead else { return }
        due = now + 10_000_000
      } else {
        // The device takes nothing yet: by the clock. What a long round missed
        // is decoded too, or the delay would grow by it.
        guard now >= due else { return }
        due += 10_000_000
      }
      var stamp = AudioStamp()
      guard live_render(handle, &samples, &stamp) == 1 else {
        due = now + 10_000_000
        return
      }
      mic.play(samples, decoded: stamp.decoded, at: now, ahead: ahead)
    }
  }
  private var topUp: UInt64 = 0, due: UInt64 = 0

  // `sink` measures the same decoder without a device.
  func pump(_ handle: OpaquePointer, sink: ((UInt64, AudioStamp, [Float]) -> Void)? = nil) {
    let now = DispatchTime.now().uptimeNanoseconds
    voice(handle, now)
    guard now >= deadline else { return }
    watch(now)
    deadline = now - deadline > 250_000_000 ? now + 10_000_000 : deadline + 10_000_000
    if mic != nil, live_mic_use(handle, -1) >= 0 {
      if use == nil { use = MicUse() }
      _ = live_mic_use(handle, use!.now ? 1 : 0)
    }
    if mic != nil { input.follow(live_mic_wanted(handle) == 1) }
    if mic == nil, let sink {
      var stamp = AudioStamp()
      if live_render(handle, &samples, &stamp) == 1 {
        sink(DispatchTime.now().uptimeNanoseconds, stamp, samples)
      }
    }
    let pcm = lock.withLock {
      let result = stereo
      stereo = []
      return result
    }
    if !pcm.isEmpty { _ = live_capture(handle, pcm, pcm.count / 2) }
  }

  #if FIXTURE
    // Lose sound capture twice, as an audio daemon restart does, and time its
    // return. Counts buffers only: nothing is kept, sent or played.
    static func lossTest() async throws {
      setbuf(stdout, nil)
      let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
      guard let display = content.displays.first else { exit(2) }
      let filter = SCContentFilter(display: display, excludingWindows: [])
      let config = SCStreamConfiguration()
      (config.width, config.height) = (64, 64)
      let audio = HostAudio(), handle = live_new(1)!
      audio.capture(config)
      let first = SCStream(filter: filter, configuration: config, delegate: nil)
      try audio.attach(first, filter)
      try await first.startCapture()
      func pump(until done: @escaping () -> Bool, seconds: Double) async -> Double? {
        let start = CACurrentMediaTime()
        while CACurrentMediaTime() - start < seconds {
          audio.pump(handle)
          if done() { return CACurrentMediaTime() - start }
          try? await Task.sleep(nanoseconds: 5_000_000)
        }
        return nil
      }
      func fresh() -> Bool { audio.lock.withLock { audio.patience == 3_000_000_000 } }
      var pass = true
      let before = await pump(until: { audio.lock.withLock { audio.logged > 50 } }, seconds: 5)
      print("sound arriving after", before ?? -1)
      _ = await pump(until: { false }, seconds: 4)
      pass = pass && before != nil && audio.stream === first
      for round in 1...2 {
        let old = audio.stream!, count = audio.lock.withLock { audio.logged }
        try old.removeStreamOutput(audio, type: .audio)
        let back = await pump(until: { audio.stream !== old && fresh() && audio.lock.withLock { audio.logged } > count + 50 }, seconds: 12)
        print("loss", round, "back after", back ?? -1)
        pass = pass && back != nil
      }
      let steady = audio.stream
      _ = await pump(until: { false }, seconds: 5)
      pass = pass && audio.stream === steady
      await audio.stop()
      try await first.stopCapture()
      let end = audio.logged
      try await Task.sleep(nanoseconds: 1_000_000_000)
      pass = pass && audio.logged == end
      live_free(handle)
      print(pass ? "PASS" : "FAIL")
      exit(pass ? 0 : 1)
    }

    // File-only loopback. No display, HAL, input injection or persistent host credentials.
    static func loopback(_ dir: String) throws {
      setbuf(stdout, nil)
      guard address.hasPrefix("127.0.0.1:") else { exit(2) }
      let root = URL(fileURLWithPath: dir)
      let handle = live_new(1)!
      defer { live_free(handle) }
      var settings = Settings()
      guard flags.contains("--pair-auto"), let pipe = argument("--trial-pipe") else { exit(2) }
      guard let input = FileHandle(forReadingAtPath: pipe),
        let bytes = try input.readToEnd(), bytes.count == 8,
        bytes.allSatisfy({ (48...57).contains($0) })
      else { exit(2) }
      let code = String(decoding: bytes, as: UTF8.self)
      live_pairing(handle, nil, 1)
      _ = live_microphone(handle, 1)
      guard live_open(handle, address, code, "", "", &settings) > 0 else { exit(1) }
      let audio = HostAudio()
      let fmt = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
      let buffer = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: 480)!
      buffer.frameLength = 480
      let file = try AVAudioFile(
        forWriting: root.appendingPathComponent("received.wav"), settings: fmt.settings)
      var rows = ""
      let tones = try testSample()
      // Verify the same interleaver also accepts packed stereo buffers.
      audio.consume(try testSample(interleaved: true))
      let packed = audio.stereo
      audio.stereo = []
      audio.consume(tones)
      guard packed.count == 960, packed == audio.stereo else { exit(1) }
      audio.stereo = []
      let start = DispatchTime.now().uptimeNanoseconds
      var next: UInt64 = 0
      while DispatchTime.now().uptimeNanoseconds - start < 30_000_000_000 {
        let rc = live_step(handle)
        if rc < 0 { break }
        if rc > 0 {
          let now = DispatchTime.now().uptimeNanoseconds
          if now >= next {
            next = next == 0 ? now + 10_000_000 : next + 10_000_000
            // Separate tones verify channel order through both network endpoints.
            audio.consume(tones)
          }
          audio.pump(handle) { time, s, data in
            buffer.floatChannelData![0].update(from: data, count: 480)
            try! file.write(from: buffer)
            rows += "\(time),\(s.first),\(s.decoded),\(s.concealed),\(s.underruns),\(s.late)\n"
          }
        }
        usleep(200)
      }
      file.close()
      try rows.write(to: root.appendingPathComponent("sink.csv"), atomically: true, encoding: .utf8)
      guard !rows.isEmpty else { exit(1) }
      print("Captured", file.url.lastPathComponent)
    }

    // Exercise the screen stream sample callback without capturing any
    // application. Each test tone completes whole cycles in 480 frames.
    private static func testSample(interleaved: Bool = false) throws -> CMSampleBuffer {
      let format = AVAudioFormat(
        commonFormat: .pcmFormatFloat32, sampleRate: 48000, channels: 2, interleaved: interleaved)!
      let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 480)!
      buffer.frameLength = 480
      for i in 0..<480 {
        for ch in 0..<2 {
          let tone = 0.15 * sin(Float(i * (ch + 1)) * .pi / 60)
          buffer.floatChannelData![interleaved ? 0 : ch][interleaved ? 2 * i + ch : i] = tone
        }
      }
      var result: CMSampleBuffer?
      var timing = CMSampleTimingInfo(
        duration: CMTime(value: 1, timescale: 48000), presentationTimeStamp: .zero,
        decodeTimeStamp: .invalid)
      guard
        CMSampleBufferCreate(
          allocator: kCFAllocatorDefault, dataBuffer: nil, dataReady: false,
          makeDataReadyCallback: nil, refcon: nil, formatDescription: format.formatDescription,
          sampleCount: 480, sampleTimingEntryCount: 1,
          sampleTimingArray: &timing, sampleSizeEntryCount: 0, sampleSizeArray: nil,
          sampleBufferOut: &result) == noErr,
        let sample = result,
        CMSampleBufferSetDataBufferFromAudioBufferList(
          sample, blockBufferAllocator: kCFAllocatorDefault,
          blockBufferMemoryAllocator: kCFAllocatorDefault, flags: 0,
          bufferList: buffer.audioBufferList) == noErr,
        CMSampleBufferSetDataReady(sample) == noErr
      else { throw CocoaError(.fileReadCorruptFile) }
      return sample
    }
  #endif
}
