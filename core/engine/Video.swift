import Foundation
import Metal
import os
import VideoToolbox

// Each handle belongs to one endpoint. Drain callbacks before returning
// through the C boundary, including on the last frame before resize.
#if os(macOS)
/// A picture the host has already converted, or will have in a moment.
/// VideoToolbox does it just before the encode otherwise, for 2 ms at 3440x1440.
nonisolated(unsafe) private var ahead: (picture: CVPixelBuffer, command: MTLCommandBuffer)?
@_cdecl("layer_ahead")
func layerAhead(_ picture: UnsafeRawPointer?, _ command: UnsafeRawPointer?) {
  ahead = picture.flatMap { p in
    command.map {
      (Unmanaged<CVPixelBuffer>.fromOpaque(p).takeUnretainedValue(),
        Unmanaged<AnyObject>.fromOpaque($0).takeUnretainedValue() as! MTLCommandBuffer)
    }
  }
}
/// One encoder, or two that share a picture.
private protocol Coder: AnyObject {
  var quantizer: UInt8 { get }
  func fits(_ w: Int32, _ h: Int32, _ source: (Int32, Int32), _ parts: Int) -> Bool
  func encode(_ pixels: UnsafeRawPointer, _ stride: Int, _ settings: VideoSettings) -> Data?
  func stuck(_ settings: VideoSettings) -> Bool
}
/// Set by the encoder's own thread, which may still run after a failed encode.
private final class Coded: @unchecked Sendable {
  let done = UnsafeMutablePointer<UInt32>.allocate(capacity: 1)
  init() { done.initialize(to: 0) }
  deinit { done.deallocate() }
}
#if os(macOS)
/// Stays awake for the encoder. Not the thread that waits for the picture:
/// that would use up its priority, and lose half its pictures beside a build.
private let awake = DispatchQueue(label: "laminar.awake", qos: .utility)
#endif
private final class Compressor: Coder {
  let session: VTCompressionSession
  let width: Int32
  let height: Int32
  let sourceWidth: Int32
  let sourceHeight: Int32
  let hevc: Bool
  var vbvBits = 0
  var maxQP = 0
  var minQP = 0
  var quantizer: UInt8 = 0
  var rate = 0
  // The rate the last picture was coded at, when the link has carried every
  // one of them, and the bits of the last key picture.
  private var spent = 0
  private var clear: UInt64 = 0
  private var keyBits = 0
  var fps = 0
  var previous = Data()
  // The first picture takes a new encoder about 30 ms longer than the next. So
  // two are made before their turn and code this picture, which nobody sees.
  // The real first one is a key picture, about as large.
  private let making = DispatchQueue(label: "laminar.two-encoders", qos: .userInitiated)
  private var asked = false
  private var latest: CVPixelBuffer?
  private let lock = NSLock()
  nonisolated(unsafe) private var made: (Compressors?, Int) = (nil, 0)
  func prepareTwo(_ settings: VideoSettings) {
    guard !asked, let latest else { return }
    asked = true
    self.latest = nil
    let (w, h) = (width, height)
    nonisolated(unsafe) let picture = latest
    making.async { [weak self] in
      let two = Compressors(w, h, 2)
      let size = two?.first(picture, settings) ?? 0
      self?.lock.withLock { self?.made = (two, size) }
    }
  }
  /// How many bytes that picture took, 0 until it's done.
  var firstOfTwo: Int { lock.withLock { made.1 } }
  func two(_ w: Int32, _ h: Int32, _ parts: Int) -> Compressors? {
    let two = making.sync { lock.withLock { made.0 } }
    return two?.fits(w, h, (w, h), parts) == true ? two : nil
  }
  private var ltr = false
  private var tokens: [(UInt32, NSNumber)] = []
  private var confirmed: NSNumber?

  // Rows below the picture that are coded and not shown.
  private let extra: Int
  init?(_ w: Int32, _ h: Int32, _ hevc: Bool, _ references: Bool,
        source: (Int32, Int32)? = nil, extra: Int = 0) {
    self.extra = extra
    var candidate: VTCompressionSession?
    // The pool holds the full capture. VT transfers it to the coded
    // dimensions in the hardware session, including the far edges.
    (sourceWidth, sourceHeight) = source ?? (w, h)
    let attributes = [
      kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
      kCVPixelBufferWidthKey: sourceWidth, kCVPixelBufferHeightKey: sourceHeight,
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary
    ] as CFDictionary
    var spec = [kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true,
                kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true]
    func create() -> OSStatus {
      VTCompressionSessionCreate(
        allocator: nil, width: w, height: h,
        codecType: hevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264,
        encoderSpecification: spec as CFDictionary, imageBufferAttributes: attributes,
        compressedDataAllocator: nil, outputCallback: nil, refcon: nil,
        compressionSessionOut: &candidate)
    }
    if create() != 0 {
      spec.removeValue(forKey: kVTVideoEncoderSpecification_EnableLowLatencyRateControl)
      let rc = create()
      guard rc == 0 else {
        fputs("Encoder: not created, status \(rc)\n", stderr)
        return nil
      }
    }
    guard let s = candidate else { return nil }
    session = s
    self.hevc = hevc
    width = w
    height = h
    guard
      VTSessionSetProperty(s, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue) == 0,
      VTSessionSetProperty(
        s, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse) == 0,
      VTSessionSetProperty(
        s, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: 1_000_000 as CFNumber) == 0
    else { return nil }
    VTSessionSetProperty(s, key: "EnableFrameDropping" as CFString, value: 0 as CFNumber)
    ltr = references && VTSessionSetProperty(s, key: kVTCompressionPropertyKey_EnableLTR, value: kCFBooleanTrue) == 0
    guard VTCompressionSessionPrepareToEncodeFrames(s) == 0 else { return nil }
  }
  deinit { VTCompressionSessionInvalidate(session) }
  private static func failed<T>(_ what: String, _ rc: OSStatus) -> T? {
    fputs("Encoder: \(what), status \(rc)\n", stderr)
    return nil
  }

  private func copyPixels(_ pixels: UnsafeRawPointer, _ sourceStride: Int) -> CVPixelBuffer? {
    var buffer: CVPixelBuffer?
    guard let pool = VTCompressionSessionGetPixelBufferPool(session),
      CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer) == 0, let image = buffer,
      CVPixelBufferGetWidth(image) == sourceWidth, CVPixelBufferGetHeight(image) == sourceHeight,
      CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA,
      CVPixelBufferLockBaseAddress(image, []) == 0
    else { return nil }
    let stride = CVPixelBufferGetBytesPerRow(image)
    let width = CVPixelBufferGetWidth(image) * 4
    let dst = CVPixelBufferGetBaseAddress(image)!
    let rows = CVPixelBufferGetHeight(image)
    for y in 0..<rows - extra { memcpy(dst + y * stride, pixels + y * sourceStride, width) }
    memset(dst + (rows - extra) * stride, 128, extra * stride)
    CVPixelBufferUnlockBaseAddress(image, [])
    return Self.placed(image)
  }
  /// Each colour sample is from the first of its four pixels. The viewer
  /// spreads it from there only if the stream says so.
  fileprivate static func placed(_ image: CVPixelBuffer) -> CVPixelBuffer {
    for key in [kCVImageBufferChromaLocationTopFieldKey, kCVImageBufferChromaLocationBottomFieldKey] {
      CVBufferSetAttachment(image, key, kCVImageBufferChromaLocation_TopLeft, .shouldPropagate)
    }
    return image
  }

  fileprivate static func converted(_ w: Int32, _ h: Int32) -> CVPixelBuffer? {
    guard let a = ahead, CVPixelBufferGetWidth(a.picture) == Int(w),
      CVPixelBufferGetHeight(a.picture) == Int(h) else { return nil }
    ahead = nil
    // Behind a game's pictures it can take long. The plain way takes 2 ms more.
    // The picture is never used again, as the chip may still write to it.
    for _ in 0..<30 where a.command.status.rawValue < MTLCommandBufferStatus.completed.rawValue { usleep(100) }
    return a.command.status == .completed ? placed(a.picture) : nil
  }

  func fits(_ w: Int32, _ h: Int32, _ source: (Int32, Int32), _ parts: Int) -> Bool {
    parts < 2 && width == w && height == h && (sourceWidth, sourceHeight) == source
  }

  func encode(_ pixels: UnsafeRawPointer, _ stride: Int, _ settings: VideoSettings) -> Data? {
    encode(Self.converted(sourceWidth, sourceHeight), pixels, stride, settings)
  }

  private func limit(_ options: VideoSettings) {
    let maxQP = options.max_qp, minQP = options.min_qp
    if options.frame_limit > 0 && (maxQP != self.maxQP || minQP != self.minQP) {
      VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MinAllowedFrameQP, value: 1 as CFNumber)
      VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MaxAllowedFrameQP, value: maxQP as CFNumber)
      VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MinAllowedFrameQP, value: minQP as CFNumber)
      self.maxQP = maxQP
      self.minQP = minQP
    }
    if options.vbv_bits > 0 && options.vbv_bits != vbvBits {
      let rc = VTSessionSetProperty(session, key: kVTCompressionPropertyKey_DataRateLimits,
        value: [NSNumber(value: options.vbv_bits / 8), NSNumber(value: Double(options.vbv_bits) / Double(options.bps))] as CFArray)
      if rc != 0 && vbvBits == 0 { NSLog("VT DataRateLimits unsupported %d", rc) }
      vbvBits = options.vbv_bits
    }
  }

  /// The viewer never gets this picture, so nothing may be predicted from it.
  func forget(_ generation: UInt32, _ unit: Data) {
    tokens.removeAll { $0.0 == generation }
    if let kind = unit.first, kind != 0 {
      previous = Data()
      confirmed = nil
    }
  }

  func encode(_ ready: CVPixelBuffer?, _ pixels: UnsafeRawPointer, _ stride: Int, _ settings: VideoSettings) -> Data? {
    limit(settings)
    guard let image = ready ?? copyPixels(pixels, stride) else { return nil }
    if settings.two_bps > 0 && !asked { latest = image }
    let reset = settings.reset
    let hz = settings.hz, bps = settings.bps, acknowledged = settings.acked
    if hz != fps {
      guard
        VTSessionSetProperty(
          session, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: hz as CFNumber) == 0
      else { return nil }
      fps = hz
    }
    if bps != rate {
      if clear > settings.pts {
        clear = settings.pts + UInt64(Double(clear - settings.pts) * Double(rate) / Double(max(bps, 1)))
      }
      guard
        VTSessionSetProperty(
          session, key: kVTCompressionPropertyKey_AverageBitRate, value: bps as CFNumber) == 0
      else { return nil }
      rate = bps
    }
    var sample: CMSampleBuffer?
    var dropped = false, result: OSStatus = 0
    let time = CMTime(value: Int64(bitPattern: settings.pts), timescale: 1_000_000_000)
    // Only cumulative canvas commits acknowledge reference pictures.
    // A cut can skip generations, so purge abandoned tokens immediately.
    var options: [CFString: Any] = [:]
    let receipts = tokens.prefix { $0.0 <= acknowledged }.map { $0.1 }
    if let last = receipts.last {
      confirmed = last
      options[kVTEncodeFrameOptionKey_AcknowledgedLTRTokens] = receipts
      tokens.removeFirst(receipts.count)
    }
    // A returning full-size stream shares the decoder with crops. Force
    // an IDR across this boundary, regardless of prior LTR receipts.
    if reset && acknowledged == 0 { confirmed = nil }
    let refresh = (reset || settings.refresh) && ltr && confirmed != nil
    if reset || refresh {
      tokens.removeAll()
      options[refresh ? kVTEncodeFrameOptionKey_ForceLTRRefresh : kVTEncodeFrameOptionKey_ForceKeyFrame] = true
    }
    let properties = options as CFDictionary
    let coded = Coded()
    let status = VTCompressionSessionEncodeFrame(
      session, imageBuffer: image,
      presentationTimeStamp: time, duration: CMTime(value: 1, timescale: CMTimeScale(hz)),
      frameProperties: properties, infoFlagsOut: nil
    ) { rc, flags, s in
      result = rc
      dropped = rc == 0 && flags.contains(.frameDropped)
      if rc == 0 { sample = s }
      note_coded(coded.done)
    }
    guard status == 0 else { return Self.failed("encode", status) }
    #if os(macOS)
      // An encoder that takes longer than this has stalled. Then sleep.
      awake.async { await_coded(coded.done, 60_000_000) }
    #endif
    let done = VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: time)
    guard done == 0 else { return Self.failed("finish", done) }
    if dropped { return Data() }
    guard let s = sample, let block = s.dataBuffer else { return Self.failed("no picture", result) }
    let attachments = CMSampleBufferGetSampleAttachmentsArray(s, createIfNecessary: false) as? [NSDictionary]
    if ltr, let token = attachments?.first?[kVTSampleAttachmentKey_RequireLTRAcknowledgementToken] as? NSNumber {
      tokens.append((settings.generation, token))
      if tokens.count > 128 { tokens.removeFirst() }
    }
    quantizer = (attachments?.first?["EncodedFrameAvgQP"] as? NSNumber)?.uint8Value ?? 0
    var data = Data()
    // Send the decoder configuration record only at random access points.
    do {
      guard let format = s.formatDescription,
        let atoms = CMFormatDescriptionGetExtension(
          format, extensionKey: kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms)
          as? NSDictionary,
        let whole = atoms[hevc ? "hvcC" : "avcC"] as? Data,
        let config = extra > 0 ? cropped(whole, extra) : whole,
        config.count < 65536
      else { return nil }
      if previous != config || (reset && !refresh) {
        data.append(hevc ? 2 : 1)
        data.append(UInt8(config.count >> 8))
        data.append(UInt8(config.count & 255))
        data.append(config)
        previous = config
      } else {
        data.append(0)
      }
    }
    guard let bytes = try? block.dataBytes() else { return nil }
    data.append(bytes)
    let bits = data.count * 8
    spent = bps
    clear = max(clear, settings.pts) + UInt64(bits) * 1_000_000_000 / UInt64(max(bps, 1))
    if attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool != true { keyBits = bits }
    return data
  }

  // VT skips pictures to pay for one that was too big for its rate, up to 15
  // for each it codes. A higher rate doesn't cancel them: it kept skipping for
  // a second at 21 Mb/s, and for four after a weak link recovered. Only a new
  // session forgets the debt, and it starts with a key picture. That is worth
  // it once the link has been idle for as long as one takes to send.
  func stuck(_ settings: VideoSettings) -> Bool {
    spent > 0 && settings.bps >= 2 * spent && settings.pts > clear
      && Double(settings.pts - clear) * Double(settings.bps) >= Double(keyBits) * 1e9
  }
}

/// Both of a Mac's encoders on one picture, half each. One takes 23 ms for
/// 3456x2168, too long for 60 a second.
private final class Compressors: Coder, @unchecked Sendable {
  let split: Split
  private let parts: [Compressor]
  private let pools: [CVPixelBufferPool]
  // Of the last picture: one half was skipped, so the viewer got neither and
  // the next has to be a key picture.
  private(set) var broken = false
  var quantizer: UInt8 { parts.map(\.quantizer).max()! }

  init?(_ w: Int32, _ h: Int32, _ count: Int) {
    guard let split = Split(Int(w), Int(h), 32, sides: count == 2) else { return nil }
    self.split = split
    var pools: [CVPixelBufferPool] = [], parts: [Compressor] = []
    for r in [split.codes(0), split.codes(1)] {
      // macOS puts both halves on one encoder if they have fewer pixels than
      // this. Rows that never change take 7% longer and no bytes.
      let few = max(0, (1920 * 1080 + r.w - 1) / r.w - r.h), extra = (few + 15) / 16 * 16
      guard let c = Compressor(Int32(r.w), Int32(r.h + extra), true, true, extra: extra),
        let p = nv12(r.w, r.h + extra) else { return nil }
      parts.append(c)
      pools.append(p)
    }
    (self.parts, self.pools) = (parts, pools)
  }

  func fits(_ w: Int32, _ h: Int32, _ source: (Int32, Int32), _ parts: Int) -> Bool {
    parts > 1 && (Int(w), Int(h), parts == 2) == (split.width, split.height, split.sides)
  }

  // The first half's sixteenths of the rate, and what its last pictures needed.
  // A game with three quarters of its detail in one half left a sixth of the data
  // unused. The quiet half keeps at least 5, for the moment it moves: an encoder
  // that runs out skips the picture, and then both need a key picture.
  private var share = 8
  private var need = 0.5
  private var usual = 0.0
  private func half(_ s: VideoSettings, _ i: Int) -> VideoSettings {
    var o = s
    let (rate, burst) = (s.bps / 16 * share, s.vbv_bits / 16 * share)
    (o.bps, o.vbv_bits) = i == 0 ? (rate, burst) : (s.bps - rate, s.vbv_bits - burst)
    return o
  }
  func stuck(_ settings: VideoSettings) -> Bool { parts.indices.contains { parts[$0].stuck(half(settings, $0)) } }
  private func divide(_ sizes: [Int]) {
    // Six steps finer takes twice the bytes.
    let at = zip(sizes, parts).map { Double($0) * pow(2, Double($1.quantizer) / 6) }
    let all = max(at[0] + at[1], 1)
    // After a cut, only the picture that made it knows the new scene.
    need += (at[0] / all - need) / (all > 2 * usual ? 1 : 8)
    usual += (all - usual) / 8
    let best = min(11, max(5, need * 16))
    if abs(best - Double(share)) > 0.75 { share = Int(best.rounded()) }
  }

  /// Codes a key picture that is never sent, and says how many bytes it took.
  func first(_ picture: CVPixelBuffer, _ settings: VideoSettings) -> Int {
    var o = settings
    (o.reset, o.acked, o.generation, o.two_bps) = (true, 0, 0, 0)
    (o.bps, o.vbv_bits) = (settings.two_bps, settings.two_bps * 6 / settings.hz)
    (o.min_qp, o.max_qp) = (max(o.min_qp, 32), 51)
    var unit: Data?
    if CVPixelBufferGetPlaneCount(picture) == 2 {
      unit = encode(picture, UnsafeRawPointer(bitPattern: 64)!, 0, o)
    } else if CVPixelBufferLockBaseAddress(picture, .readOnly) == 0 {
      unit = encode(nil, CVPixelBufferGetBaseAddress(picture)!, CVPixelBufferGetBytesPerRow(picture), o)
      CVPixelBufferUnlockBaseAddress(picture, .readOnly)
    }
    for p in parts { p.forget(0, Data([2])) }
    return unit?.count ?? 0
  }

  func encode(_ pixels: UnsafeRawPointer, _ stride: Int, _ settings: VideoSettings) -> Data? {
    encode(Compressor.converted(Int32(split.width), Int32(split.height)), pixels, stride, settings)
  }

  /// Nil if an encoder failed, empty if one of them skipped the picture.
  private func encode(_ whole: CVPixelBuffer?, _ pixels: UnsafeRawPointer, _ stride: Int, _ settings: VideoSettings) -> Data? {
    let options = [half(settings, 0), half(settings, 1)]
    nonisolated(unsafe) let whole = whole, pixels = pixels
    if let whole { guard CVPixelBufferLockBaseAddress(whole, .readOnly) == 0 else { return nil } }
    defer { if let whole { CVPixelBufferUnlockBaseAddress(whole, .readOnly) } }
    let units = both { i -> Data? in
      let r = self.split.codes(i)
      var ready: CVPixelBuffer?
      if let whole {
        guard CVPixelBufferPoolCreatePixelBuffer(nil, self.pools[i], &ready) == 0, let part = ready,
          CVPixelBufferLockBaseAddress(part, []) == 0 else { return nil }
        copy(whole, (r.x, r.y), part, (0, 0), (r.w, r.h))
        for p in 0..<2 {
          let row = CVPixelBufferGetBytesPerRowOfPlane(part, p), rows = CVPixelBufferGetHeightOfPlane(part, p)
          memset(CVPixelBufferGetBaseAddressOfPlane(part, p)! + (r.h >> p) * row, 128, (rows - r.h >> p) * row)
        }
        CVPixelBufferUnlockBaseAddress(part, [])
        _ = Compressor.placed(part)
      }
      return self.parts[i].encode(ready, pixels + r.y * stride + r.x * 4, stride, options[i])
    }
    guard let first = units[0], let second = units[1] else { return nil }
    broken = first.isEmpty != second.isEmpty
    if first.isEmpty || second.isEmpty {
      for (p, unit) in zip(parts, [first, second]) { p.forget(settings.generation, unit) }
      return Data()
    }
    divide([first.count, second.count])
    var data = Data([4, UInt8(split.shared >> 8) | (split.sides ? 128 : 0), UInt8(split.shared & 255)])
    withUnsafeBytes(of: UInt32(first.count).bigEndian) { data.append(contentsOf: $0) }
    return data + first + second
  }
}

private func coder(_ p: UnsafeMutableRawPointer) -> Coder {
  Unmanaged<AnyObject>.fromOpaque(p).takeUnretainedValue() as! Coder
}
#endif

/// Where a picture in two parts is cut: between two squares, side by side or
/// one above the other. Each part also codes some pixels past the cut. They are
/// not shown, they only help it predict what moves across.
private struct Split: Equatable {
  struct Area { let x: Int, y: Int, w: Int, h: Int }
  let width: Int, height: Int, shared: Int, sides: Bool, cut: Int
  init?(_ width: Int, _ height: Int, _ shared: Int, sides: Bool) {
    let long = sides ? width : height
    cut = (long / 2 + 32) / 64 * 64
    (self.width, self.height, self.shared, self.sides) = (width, height, shared, sides)
    guard width > 0, height > 0, width % 2 == 0, height % 2 == 0, shared % 4 == 0, (0...128).contains(shared),
      cut >= 128, long - cut >= 128 else { return nil }
  }
  private func area(_ from: Int, _ to: Int) -> Area {
    sides ? Area(x: from, y: 0, w: to - from, h: height) : Area(x: 0, y: from, w: width, h: to - from)
  }
  /// What a part codes, and what is shown of it.
  func codes(_ i: Int) -> Area {
    i == 0 ? area(0, cut + shared / 2) : area(cut - shared / 2, sides ? width : height)
  }
  func shows(_ i: Int) -> Area { i == 0 ? area(0, cut) : area(cut, sides ? width : height) }
}

private func nv12(_ w: Int, _ h: Int) -> CVPixelBufferPool? {
  var made: CVPixelBufferPool?
  CVPixelBufferPoolCreate(nil, nil, [
    kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelBufferWidthKey: w, kCVPixelBufferHeightKey: h, kCVPixelBufferMetalCompatibilityKey: true,
    kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
  ] as CFDictionary, &made)
  return made
}

/// A part of one NV12 picture into another. Both are locked, all numbers even.
private func copy(_ from: CVPixelBuffer, _ a: (x: Int, y: Int), _ to: CVPixelBuffer, _ b: (x: Int, y: Int), _ size: (w: Int, h: Int)) {
  for p in 0..<2 {
    let s = CVPixelBufferGetBytesPerRowOfPlane(from, p), t = CVPixelBufferGetBytesPerRowOfPlane(to, p)
    // A colour sample is two bytes for two pixels, so x is the same in both planes.
    let source = CVPixelBufferGetBaseAddressOfPlane(from, p)! + (a.y >> p) * s + a.x
    let target = CVPixelBufferGetBaseAddressOfPlane(to, p)! + (b.y >> p) * t + b.x
    for y in 0..<(size.h >> p) { memcpy(target + y * t, source + y * s, size.w) }
  }
}

/// The same work for both parts at once.
private func both<T>(_ work: @escaping (Int) -> T?) -> [T?] {
  nonisolated(unsafe) var done: [T?] = [nil, nil]
  nonisolated(unsafe) let work = work
  let lock = NSLock()
  DispatchQueue.concurrentPerform(iterations: 2) { i in
    let one = autoreleasepool { work(i) }
    lock.withLock { done[i] = one }
  }
  return done
}

@_cdecl("layer_av1_supported")
func layerAV1Supported() -> Bool {
  VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)
}

/// Once a device has said it has HEVC hardware, it keeps that answer: a passing
/// fault must not end a session for good.
private let hevcSeen = OSAllocatedUnfairLock(initialState: false)
@_cdecl("layer_hevc_supported")
func layerHEVCSupported() -> Bool {
  #if targetEnvironment(simulator)
  #if FIXTURE
  if CommandLine.arguments.contains("--no-hevc") { return false }
  #endif
  return true
  #else
  return hevcSeen.withLock { seen in
    if !seen { seen = VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) }
    return seen
  }
  #endif
}

/// The same hvcC, and its picture without the last rows: every decoder leaves
/// out what the sequence parameters call outside.
private func cropped(_ hvcC: Data, _ rows: Int) -> Data? {
  let bytes = [UInt8](hvcC)
  guard bytes.count > 22 else { return nil }
  var out = Array(bytes[..<23]), at = 23, done = false
  for _ in 0..<bytes[22] {
    guard at + 3 <= bytes.count else { return nil }
    let kind = bytes[at] & 63, count = Int(bytes[at + 1]) << 8 | Int(bytes[at + 2])
    out += bytes[at..<at + 3]
    at += 3
    for _ in 0..<count {
      guard at + 2 <= bytes.count else { return nil }
      let end = at + 2 + (Int(bytes[at]) << 8 | Int(bytes[at + 1]))
      guard end <= bytes.count else { return nil }
      var set = Array(bytes[at + 2..<end])
      if kind == 33 {
        guard let new = croppedSequence(set, rows) else { return nil }
        (set, done) = (new, true)
      }
      out += [UInt8(set.count >> 8), UInt8(set.count & 255)] + set
      at = end
    }
  }
  return done ? Data(out + bytes[at...]) : nil
}
/// H.265, 7.3.2.2.1: the conformance window comes right after the size.
private func croppedSequence(_ unit: [UInt8], _ rows: Int) -> [UInt8]? {
  var plain: [UInt8] = []
  for (i, b) in unit.enumerated() where !(b == 3 && i > 1 && unit[i - 1] == 0 && unit[i - 2] == 0) { plain.append(b) }
  var bits = plain.flatMap { b in (0..<8).map { b >> (7 - $0) & 1 } }, at = 16
  func number() -> Int? {
    guard let one = bits[min(at, bits.count)...].firstIndex(of: 1), case let n = one - at, one + n < bits.count, n < 31 else { return nil }
    at = one + n + 1
    return bits[one...one + n].reduce(0) { $0 << 1 | Int($1) } - 1
  }
  func code(_ v: Int) -> [UInt8] {
    let n = Int.bitWidth - (v + 1).leadingZeroBitCount
    return Array(repeating: 0, count: n - 1) + (0..<n).map { UInt8((v + 1) >> (n - 1 - $0) & 1) }
  }
  // The profile, and what the lower temporal layers say of their own.
  guard bits.count > 152 else { return nil }
  let layers = Int(bits[20] << 2 | bits[21] << 1 | bits[22])
  at = 16 + 8 + 96
  if layers > 0 {
    for i in 0..<layers { at += Int(bits[120 + 2 * i]) * 88 + Int(bits[121 + 2 * i]) * 8 }
    at += 16
  }
  // 4:2:0 is 1.
  guard number() != nil, number() == 1, number() != nil, number() != nil, at < bits.count else { return nil }
  var window = [0, 0, 0, 0]
  let flag = at
  at += 1
  if bits[flag] == 1 { for i in 0..<4 { guard let v = number() else { return nil }; window[i] = v } }
  window[3] += rows / 2
  guard let stop = bits.lastIndex(of: 1), stop >= at else { return nil }
  bits = bits[..<flag] + [1] + window.flatMap(code) + bits[at...stop]
  bits += Array(repeating: 0, count: (8 - bits.count % 8) % 8)
  var out: [UInt8] = []
  for i in stride(from: 0, to: bits.count, by: 8) {
    let b = bits[i..<i + 8].reduce(0) { $0 << 1 | $1 }
    if b <= 3 && out.suffix(2) == [0, 0] { out.append(3) }
    out.append(b)
  }
  return out
}

// Where an HEVC stream says its colour samples are. VideoToolbox finds it in
// the parameter sets, but not when it is given the whole hvcC.
private func chromaPlace(_ hvcC: Data) -> CFPropertyList? {
  let bytes = [UInt8](hvcC)
  guard bytes.count > 22 else { return nil }
  var sets: [[UInt8]] = [], at = 23
  for _ in 0..<bytes[22] {
    guard at + 3 <= bytes.count else { return nil }
    let count = Int(bytes[at + 1]) << 8 | Int(bytes[at + 2])
    at += 3
    for _ in 0..<count {
      guard at + 2 <= bytes.count else { return nil }
      let end = at + 2 + (Int(bytes[at]) << 8 | Int(bytes[at + 1]))
      guard end <= bytes.count else { return nil }
      sets.append([UInt8](bytes[(at + 2)..<end]))
      at = end
    }
  }
  guard !sets.isEmpty else { return nil }
  let whole = sets.flatMap { $0 }
  var parsed: CMFormatDescription?
  whole.withUnsafeBufferPointer { all in
    var start = all.baseAddress!
    let pointers = sets.map { set in
      defer { start += set.count }
      return start
    }
    CMVideoFormatDescriptionCreateFromHEVCParameterSets(
      allocator: nil, parameterSetCount: sets.count, parameterSetPointers: pointers,
      parameterSetSizes: sets.map(\.count), nalUnitHeaderLength: 4, extensions: nil,
      formatDescriptionOut: &parsed)
  }
  return parsed.flatMap {
    CMFormatDescriptionGetExtension($0, extensionKey: kCMFormatDescriptionExtension_ChromaLocationTopField)
  }
}

private class Decoding {
  /// What `layer_picture` hands out.
  var picture: CVPixelBuffer?
}

private final class Decoder: Decoding {
  let session: VTDecompressionSession
  let format: CMVideoFormatDescription
  init?(_ w: Int32, _ h: Int32, _ tag: UInt8, _ config: Data, _ metal: Bool, _ noHEVC: UnsafeMutablePointer<Bool>?) {
    let atom = tag == 3 ? "av1C" : tag == 2 ? "hvcC" : "avcC"
    let codec = tag == 3 ? kCMVideoCodecType_AV1 : tag == 2 ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264
    // Every host codes BT.709. Unnamed, VideoToolbox takes a small picture for BT.601.
    var ext: [CFString: Any] = [
      kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: [atom: config],
      kCMFormatDescriptionExtension_YCbCrMatrix: kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2
    ]
    if tag == 2, let place = chromaPlace(config) {
      ext[kCMFormatDescriptionExtension_ChromaLocationTopField] = place
      ext[kCMFormatDescriptionExtension_ChromaLocationBottomField] = place
    }
    var desc: CMVideoFormatDescription?
    guard
      CMVideoFormatDescriptionCreate(
        allocator: nil, codecType: codec,
        width: w, height: h, extensions: ext as CFDictionary, formatDescriptionOut: &desc) == 0,
      let d = desc
    else { return nil }
    format = d
    var candidate: VTDecompressionSession?
    #if targetEnvironment(simulator)
    if tag == 2 && !layerHEVCSupported() { noHEVC?.pointee = true; return nil }
    let spec: CFDictionary? = nil
    #else
    let spec = [kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: true] as CFDictionary
    #endif
    let attrs = [
      kCVPixelBufferPixelFormatTypeKey: metal ? kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange : kCVPixelFormatType_32BGRA,
      kCVPixelBufferMetalCompatibilityKey: true,
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary
    ] as CFDictionary
    guard
      VTDecompressionSessionCreate(
        allocator: nil, formatDescription: d,
        decoderSpecification: spec, imageBufferAttributes: attrs,
        outputCallback: nil, decompressionSessionOut: &candidate) == 0,
      let s = candidate
    else {
      // iOS can take a working decoder away in the background. Only missing
      // hardware is final, never a busy decoder or a failed picture.
      if tag == 2 && !layerHEVCSupported() { noHEVC?.pointee = true }
      return nil
    }
    session = s
    VTSessionSetProperty(s, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
  }
  deinit { VTDecompressionSessionInvalidate(session) }

  /// The decoder a unit brings along, if any, and where its picture begins.
  static func open(_ bytes: UnsafePointer<UInt8>, _ n: Int, _ w: Int32, _ h: Int32, _ metal: Bool,
                   _ noHEVC: UnsafeMutablePointer<Bool>? = nil) -> (Decoder?, Int)? {
    guard n > 1 else { return nil }
    if bytes[0] == 0 { return (nil, 1) }
    guard n > 3, bytes[0] <= 3 else { return nil }
    let offset = 3 + Int(bytes[1]) * 256 + Int(bytes[2])
    guard offset < n, let s = Decoder(w, h, bytes[0], Data(bytes: bytes + 3, count: offset - 3), metal, noHEVC)
    else { return nil }
    return (s, offset)
  }

  func image(_ data: Data, _ w: Int, _ h: Int) -> CVPixelBuffer? {
    guard let block = try? CMBlockBuffer(length: data.count),
      data.withUnsafeBytes({
        CMBlockBufferReplaceDataBytes(
          with: $0.baseAddress!, blockBuffer: block, offsetIntoDestination: 0,
          dataLength: data.count)
      }) == 0,
      let sample = try? CMSampleBuffer(
        dataBuffer: block, formatDescription: format, numSamples: 1,
        sampleTimings: [], sampleSizes: [data.count])
    else { return nil }
    var output: CVPixelBuffer?, decoded: OSStatus = 0
    let status = VTDecompressionSessionDecodeFrame(
      session, sampleBuffer: sample, flags: [], infoFlagsOut: nil
    ) { rc, _, image, _, _ in
      decoded = rc
      if rc == 0 { output = image }
    }
    guard status == 0, VTDecompressionSessionWaitForAsynchronousFrames(session) == 0,
      let image = output, CVPixelBufferGetWidth(image) == w, CVPixelBufferGetHeight(image) == h
    else {
      fputs("Decoder: no picture from \(data.count) bytes, status \(status) \(decoded)\n", stderr)
      return nil
    }
    return image
  }

  func decode(_ data: Data, _ out: UnsafeMutableRawPointer?, _ w: Int, _ h: Int) -> Bool {
    guard let image = image(data, w, h) else { return false }
    guard let out else {
      guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange else { return false }
      picture = image
      return true
    }
    guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA,
      CVPixelBufferLockBaseAddress(image, .readOnly) == 0
    else { return false }
    let stride = CVPixelBufferGetBytesPerRow(image)
    let src = CVPixelBufferGetBaseAddress(image)!
    for y in 0..<h { memcpy(out + y * w * 4, src + y * stride, w * 4) }
    CVPixelBufferUnlockBaseAddress(image, .readOnly)
    return true
  }
}

/// A picture whose halves were coded apart. Both are shown, or neither.
private final class Decoders: Decoding {
  let split: Split, metal: Bool
  // Each has a place of its own, as both are decoded at once.
  private final class Half { var decoder: Decoder? }
  private let halves = [Half(), Half()]
  private let pool: CVPixelBufferPool
  init?(_ split: Split, _ metal: Bool) {
    guard let pool = nv12(split.width, split.height) else { return nil }
    (self.split, self.metal, self.pool) = (split, metal, pool)
  }

  func decode(_ units: [UnsafeBufferPointer<UInt8>], _ out: UnsafeMutableRawPointer?) -> Bool {
    let images = both { i -> CVPixelBuffer? in
      let unit = units[i], r = self.split.codes(i), half = self.halves[i]
      guard let start = unit.baseAddress, !unit.isEmpty,
        let (new, offset) = Decoder.open(start, unit.count, Int32(r.w), Int32(r.h), self.metal)
      else { return nil }
      if let new { half.decoder = new }
      return half.decoder?.image(Data(bytes: start + offset, count: unit.count - offset), r.w, r.h)
    }
    let kind = metal ? kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange : kCVPixelFormatType_32BGRA
    guard let first = images[0], let second = images[1],
      [first, second].allSatisfy({ CVPixelBufferGetPixelFormatType($0) == kind }) else { return false }
    var made: CVPixelBuffer?
    if out == nil {
      guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &made) == 0, let made,
        CVPixelBufferLockBaseAddress(made, []) == 0 else { return false }
    }
    nonisolated(unsafe) let whole = made, out = out, parts = [first, second]
    let copied = both { i -> Bool? in
      let image = parts[i], from = self.split.codes(i), r = self.split.shows(i)
      guard CVPixelBufferLockBaseAddress(image, .readOnly) == 0 else { return nil }
      defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
      if let whole {
        copy(image, (r.x - from.x, r.y - from.y), whole, (r.x, r.y), (r.w, r.h))
      } else if let out {
        let stride = CVPixelBufferGetBytesPerRow(image)
        let source = CVPixelBufferGetBaseAddress(image)! + (r.y - from.y) * stride + (r.x - from.x) * 4
        for y in 0..<r.h {
          memcpy(out + ((r.y + y) * self.split.width + r.x) * 4, source + y * stride, r.w * 4)
        }
      }
      return true
    }
    if let whole { CVPixelBufferUnlockBaseAddress(whole, []) }
    guard copied[0] != nil, copied[1] != nil else { return false }
    if let whole {
      CVBufferPropagateAttachments(first, whole)
      picture = whole
    }
    return true
  }
}

@_cdecl("layer_free")
func releaseLayer(_ ptr: UnsafeMutableRawPointer) {
  Unmanaged<AnyObject>.fromOpaque(ptr).release()
}

#if os(macOS)
@_cdecl("layer_prepare")
func layerPrepare(_ w: Int32, _ h: Int32) -> UnsafeMutableRawPointer? {
  autoreleasepool {
    guard let s = Compressor(w, h, true, true) ?? Compressor(w, h, false, true)
    else { return nil }
    return Unmanaged.passRetained(s).toOpaque()
  }
}

@_cdecl("layer_encode")
func layerEncode(
  _ ptr: UnsafeMutablePointer<UnsafeMutableRawPointer?>, _ w: Int32, _ h: Int32,
  _ pixels: UnsafeRawPointer, _ stride: Int, _ rows: Int,
  _ settings: UnsafePointer<VideoSettings>,
  _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ qp: UnsafeMutablePointer<UInt8>
) -> Int {
  return autoreleasepool {
    let options = settings.pointee
    let generation = options.generation
    let source = (Int32(stride / 4) & ~1, Int32(rows) & ~1)
    var retried = false
    func encode() -> Data? {
      var ready: Compressors?
      if let old = ptr.pointee,
        !coder(old).fits(w, h, source, options.parts) || options.h264 && (coder(old) as? Compressor)?.hevc != false {
        if options.parts > 1 { ready = (coder(old) as? Compressor)?.two(w, h, options.parts) }
        releaseLayer(old)
        ptr.pointee = nil
      }
      if ptr.pointee == nil {
        guard let s: Coder = options.parts > 1 ? ready ?? Compressors(w, h, options.parts)
          : (options.h264 ? nil : Compressor(w, h, true, generation != 0, source: source))
            ?? Compressor(w, h, false, generation != 0, source: source) else { return nil }
        ptr.pointee = Unmanaged.passRetained(s as AnyObject).toOpaque()
      }
      let s = coder(ptr.pointee!)
      let bytes = s.encode(pixels, stride, options)
      // An encoder error costs a key picture from a new one, not the session.
      if bytes == nil && !retried {
        retried = true
        fputs("Encoder: failed, starting a new one\n", stderr)
        releaseLayer(ptr.pointee!)
        ptr.pointee = nil
        return encode()
      }
      if bytes?.isEmpty == false { qp.pointee = s.quantizer }
      if bytes?.isEmpty == true && s.stuck(options) {
        releaseLayer(ptr.pointee!)
        ptr.pointee = nil
        return encode()
      }
      if options.two_bps > 0 { (coder(ptr.pointee!) as? Compressor)?.prepareTwo(options) }
      return bytes
    }
    guard let bytes = encode() else { return 0 }
    // Nothing to send. After -2 the next picture has to be a key picture.
    if bytes.isEmpty { return (ptr.pointee.map(coder) as? Compressors)?.broken == true ? -2 : -1 }
    guard bytes.count <= capacity else { return 0 }
    bytes.copyBytes(to: out, count: bytes.count)
    return bytes.count
  }
}

/// The size of a first picture from two encoders, 0 while there is none.
@_cdecl("layer_first_of_two")
func layerFirstOfTwo(_ ptr: UnsafeRawPointer) -> Int {
  (Unmanaged<AnyObject>.fromOpaque(ptr).takeUnretainedValue() as? Compressor)?.firstOfTwo ?? 0
}
#endif

@_cdecl("layer_decode")
func layerDecode(
  _ ptr: UnsafeMutablePointer<UnsafeMutableRawPointer?>, _ w: Int32, _ h: Int32,
  _ bytes: UnsafePointer<UInt8>, _ n: Int, _ out: UnsafeMutableRawPointer?
) -> Bool {
  layerDecodeChecked(ptr, w, h, bytes, n, out, nil)
}

@_cdecl("layer_decode_checked")
func layerDecodeChecked(
  _ ptr: UnsafeMutablePointer<UnsafeMutableRawPointer?>, _ w: Int32, _ h: Int32,
  _ bytes: UnsafePointer<UInt8>, _ n: Int, _ out: UnsafeMutableRawPointer?, _ noHEVC: UnsafeMutablePointer<Bool>?
) -> Bool {
  autoreleasepool {
    func replace(_ s: Decoding) {
      if let old = ptr.pointee { releaseLayer(old) }
      ptr.pointee = Unmanaged.passRetained(s).toOpaque()
    }
    func current() -> Decoding? { ptr.pointee.map { Unmanaged<Decoding>.fromOpaque($0).takeUnretainedValue() } }
    if n > 7, bytes[0] == 4 {
      let first = (3..<7).reduce(0) { $0 << 8 | Int(bytes[$1]) }
      guard first <= n - 7, let split = Split(Int(w), Int(h), Int(bytes[1] & 127) << 8 | Int(bytes[2]), sides: bytes[1] & 128 != 0) else { return false }
      let old = current() as? Decoders
      if old?.split != split || old?.metal != (out == nil) {
        guard let s = Decoders(split, out == nil) else { return false }
        replace(s)
      }
      return (current() as! Decoders).decode([
        UnsafeBufferPointer(start: bytes + 7, count: first),
        UnsafeBufferPointer(start: bytes + 7 + first, count: n - 7 - first),
      ], out)
    }
    guard let (new, offset) = Decoder.open(bytes, n, w, h, out == nil, noHEVC) else { return false }
    if let new { replace(new) }
    guard let s = current() as? Decoder else { return false }
    return s.decode(Data(bytes: bytes + offset, count: n - offset), out, Int(w), Int(h))
  }
}

/// Where a picture's two planes are, until `layer_planes_done`: address and row
/// length of each, and whether a colour sample sits in the middle of its four
/// pixels, across and down.
@_cdecl("layer_planes")
func layerPlanes(_ ptr: UnsafeRawPointer, _ out: UnsafeMutablePointer<Int>) -> Bool {
  let image = Unmanaged<CVPixelBuffer>.fromOpaque(ptr).takeUnretainedValue()
  guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    CVPixelBufferLockBaseAddress(image, .readOnly) == 0 else { return false }
  let place = CVBufferCopyAttachment(image, kCVImageBufferChromaLocationTopFieldKey, nil) as! CFString?
  for i in 0..<2 {
    out[2 * i] = Int(bitPattern: CVPixelBufferGetBaseAddressOfPlane(image, i))
    out[2 * i + 1] = CVPixelBufferGetBytesPerRowOfPlane(image, i)
  }
  out[4] = place == kCVImageBufferChromaLocation_Center || place == kCVImageBufferChromaLocation_Top ? 1 : 0
  out[5] = place == kCVImageBufferChromaLocation_TopLeft || place == kCVImageBufferChromaLocation_Top ? 0 : 1
  return true
}
@_cdecl("layer_planes_done")
func layerPlanesDone(_ ptr: UnsafeRawPointer) {
  CVPixelBufferUnlockBaseAddress(Unmanaged<CVPixelBuffer>.fromOpaque(ptr).takeUnretainedValue(), .readOnly)
}
@_cdecl("layer_keep")
func layerKeep(_ ptr: UnsafeRawPointer) {
  _ = Unmanaged<CVPixelBuffer>.fromOpaque(ptr).retain()
}

@_cdecl("layer_picture")
func layerPicture(_ ptr: UnsafeMutableRawPointer) -> UnsafeMutableRawPointer? {
  guard let image = Unmanaged<Decoding>.fromOpaque(ptr).takeUnretainedValue().picture else { return nil }
  return Unmanaged.passRetained(image).toOpaque()
}
