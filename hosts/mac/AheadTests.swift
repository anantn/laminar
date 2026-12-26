// The chip's comparison and conversion against a plain comparison and VideoToolbox's own conversion.
import AppKit
import CoreMedia
import VideoToolbox
let W = 3440, H = 1440
func buf(_ f: OSType, _ W: Int = W, _ H: Int = H) -> CVPixelBuffer { var b: CVPixelBuffer?
  CVPixelBufferCreate(nil, W, H, f, [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary, kCVPixelBufferMetalCompatibilityKey: true] as CFDictionary, &b); return b! }
func fill(_ b: CVPixelBuffer, _ f: (Int, Int) -> UInt32) { CVPixelBufferLockBaseAddress(b, [])
  let p = CVPixelBufferGetBaseAddress(b)!, s = CVPixelBufferGetBytesPerRow(b), (W, H) = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b))
  for y in 0..<H { let r = (p + y * s).assumingMemoryBound(to: UInt32.self); for x in 0..<W { r[x] = f(x, y) | 0xff000000 } }
  CVPixelBufferUnlockBaseAddress(b, []) }
func noise(_ x: Int, _ y: Int) -> UInt32 { var n = UInt32(truncatingIfNeeded: x &* 7919 &+ y &* 104729); n = (n ^ (n >> 13)) &* 1274126177; return (n ^ (n >> 16)) & 0xffffff }
func size(_ hvcC: [UInt8]) -> CMVideoDimensions {
  var sets: [[UInt8]] = [], at = 23
  while at < hvcC.count {
    let end = at + 5 + Int(hvcC[at + 3]) * 256 + Int(hvcC[at + 4])
    precondition(hvcC[at + 2] == 1)
    sets.append(Array(hvcC[at + 5..<end])); at = end
  }
  var f: CMFormatDescription?, all = sets.flatMap { $0 }
  all.withUnsafeMutableBufferPointer { b in
    var start = UnsafePointer(b.baseAddress!)
    let each = sets.map { set in defer { start += set.count }; return start }
    CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator: nil, parameterSetCount: sets.count, parameterSetPointers: each,
      parameterSetSizes: sets.map(\.count), nalUnitHeaderLength: 4, extensions: nil, formatDescriptionOut: &f)
  }
  return CMVideoFormatDescriptionGetDimensions(f!)
}
/// Halves this small are coded with rows of their own below the picture. The viewer must
/// get the picture without them, right down to its last row, from pixels and from the chip.
func halves() {
  let (w, h) = (2560, 1440), page = buf(kCVPixelFormatType_32BGRA, w, h)
  fill(page) { x, y in UInt32((x / 16 + y / 8) % 200 + 20) &* 0x10101 }
  let ahead = Ahead(w, h)!; _ = ahead.start(page, 1_000_000_000, replaced: nil)
  let made = ahead.start(page, 1_010_000_000, replaced: nil)!
  while made.changes() == nil { usleep(200) }
  for prepared in [false, true] {
    var s = VideoSettings(), out = [UInt8](repeating: 0, count: 32 << 20), qp: UInt8 = 0, e: UnsafeMutableRawPointer?, d: UnsafeMutableRawPointer?
    (s.hz, s.bps, s.vbv_bits, s.frame_limit, s.min_qp, s.max_qp, s.reset, s.generation, s.parts) = (60, 80_000_000, 40_000_000, 32 << 20, 10, 20, true, 1, 2)
    CVPixelBufferLockBaseAddress(page, .readOnly); defer { CVPixelBufferUnlockBaseAddress(page, .readOnly) }
    if prepared { layerAhead(UnsafeRawPointer(Unmanaged.passUnretained(made.image).toOpaque()), made.command) }
    let n = layerEncode(&e, Int32(w), Int32(h), CVPixelBufferGetBaseAddress(page)!, CVPixelBufferGetBytesPerRow(page), h, &s, &out, out.count, &qp)
    precondition(n > 3 && out[0] == 4 && layerDecode(&d, Int32(w), Int32(h), out, n, nil), "no picture from two halves: \(n)")
    // This decoder is told the size. Others only have the stream's word for it.
    let said = size(Array(out[10..<10 + Int(out[8]) * 256 + Int(out[9])]))
    precondition(said.width == w / 2 + 16 && said.height == h, "the stream says \(said)")
    let shown = Unmanaged<CVPixelBuffer>.fromOpaque(layerPicture(d!)!).takeRetainedValue()
    precondition(CVPixelBufferGetWidth(shown) == w && CVPixelBufferGetHeight(shown) == h)
    CVPixelBufferLockBaseAddress(shown, .readOnly); CVPixelBufferLockBaseAddress(made.image, .readOnly)
    let p = CVPixelBufferGetBaseAddressOfPlane(shown, 0)!.assumingMemoryBound(to: UInt8.self), q = CVPixelBufferGetBaseAddressOfPlane(made.image, 0)!.assumingMemoryBound(to: UInt8.self)
    let a = CVPixelBufferGetBytesPerRowOfPlane(shown, 0), b = CVPixelBufferGetBytesPerRowOfPlane(made.image, 0)
    for rows in [0..<8, h - 8..<h] {
      let wrong = rows.reduce(0) { sum, y in (0..<w).reduce(sum) { $0 + abs(Int(p[y * a + $1]) - Int(q[y * b + $1])) } }
      precondition(wrong < 2 * rows.count * w, "rows \(rows) are wrong by \(Double(wrong) / Double(rows.count * w)) on average")
    }
    releaseLayer(e!); releaseLayer(d!)
  }
}
@main struct T { static func main() {
  let a = buf(kCVPixelFormatType_32BGRA), b = buf(kCVPixelFormatType_32BGRA), c = buf(kCVPixelFormatType_32BGRA)
  let spots = [(0, 0), (63, 63), (64, 63), (3439, 1439), (1000, 700)], more = [(2000, 100), (1000, 700)]
  fill(a, noise)
  fill(b) { x, y in spots.contains { $0 == (x, y) } ? noise(x, y) ^ 1 : noise(x, y) }
  fill(c) { x, y in more.contains { $0 == (x, y) } ? noise(x, y) ^ 2 : noise(x, y) }
  let w = Ahead(W, H)!
  precondition(w.start(a, 1_000_000_000, replaced: nil) == nil)
  let one = w.start(b, 1_010_000_000, replaced: nil)!, two = w.start(c, 1_020_000_000, replaced: one)!
  precondition(one.from == 1_000_000_000 && two.from == 1_000_000_000)
  let across = (W + 63) / 64
  func set(_ s: [(Int, Int)]) -> Set<Int> { Set(s.map { $0.1 / 64 * across + $0.0 / 64 }) }
  while one.changes() == nil || two.changes() == nil { usleep(200) }
  func found(_ k: Ahead.Work) -> Set<Int> { let m = k.changes()!; return Set(m.indices.filter { m[$0] != 0 }) }
  precondition(found(one) == set(spots), "\(found(one)) \(set(spots))")
  precondition(found(two) == set(spots + more), "\(found(two))")
  let three = w.start(a, 1_030_000_000, replaced: nil)!
  precondition(three.from == 1_020_000_000)
  precondition(w.start(b, 2_000_000_000, replaced: three) == nil, "woke the chip after a rest")
  // Nobody takes any: the pictures don't pile up, and after a few it gives up adding.
  var kept = w.start(a, 2_001_000_000, replaced: nil)!
  let first = kept.from
  weak var gone: CVPixelBuffer?
  for i in 1...8 {
    while kept.changes() == nil && kept.from != 0 { usleep(200) }
    gone = kept.image
    kept = w.start(i % 2 == 0 ? a : b, 2_001_000_000 + UInt64(i) * 1_000_000, replaced: kept)!
    precondition(kept.from == (i < 4 ? first : 0), "capture \(i) counts from \(kept.from)")
    // The chip lets go of it when it's done, which takes a moment, longer on a busy Mac.
    for _ in 0..<10_000 where gone != nil { usleep(200) }
    precondition(gone == nil, "a skipped picture is still in memory")
  }
  // What the stream says about itself is the same either way.
  func config(_ work: Ahead.Work?) -> [UInt8] {
    var s = VideoSettings(), out = [UInt8](repeating: 0, count: 32 << 20), qp: UInt8 = 0, e: UnsafeMutableRawPointer?
    (s.hz, s.bps, s.vbv_bits, s.frame_limit, s.min_qp, s.max_qp, s.reset, s.generation) = (60, 40_000_000, 4_000_000, 32 << 20, 26, 51, true, 1)
    CVPixelBufferLockBaseAddress(c, .readOnly); defer { CVPixelBufferUnlockBaseAddress(c, .readOnly) }
    if let work { layerAhead(UnsafeRawPointer(Unmanaged.passUnretained(work.image).toOpaque()), work.command) }
    let n = layerEncode(&e, Int32(W), Int32(H), CVPixelBufferGetBaseAddress(c)!, CVPixelBufferGetBytesPerRow(c), H, &s, &out, out.count, &qp)
    precondition(n > 3 && out[0] == 2, "no key picture: \(n)"); releaseLayer(e!)
    return Array(out[3..<3 + Int(out[1]) * 256 + Int(out[2])])
  }
  // A virtual Mac has no chip of its own for colours and streams, so there is nothing to compare ours with.
  var virtual: Int32 = 0, size = MemoryLayout<Int32>.size
  if sysctlbyname("kern.hv_vmm_present", &virtual, &size, nil, 0) == 0 && virtual != 0 { print("ok changes; a virtual Mac, so no colours or streams"); return }
  let four = w.start(c, 2_010_000_000, replaced: nil)!
  while four.changes() == nil { usleep(200) }
  var tr: VTPixelTransferSession?; VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &tr)
  let theirs = buf(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange); VTPixelTransferSessionTransferImage(tr!, from: c, to: theirs)
  var most = [0, 0], different = [0, 0]
  for pl in 0..<2 { CVPixelBufferLockBaseAddress(theirs, .readOnly); CVPixelBufferLockBaseAddress(four.image, .readOnly)
    let p = CVPixelBufferGetBaseAddressOfPlane(theirs, pl)!.assumingMemoryBound(to: UInt8.self), q = CVPixelBufferGetBaseAddressOfPlane(four.image, pl)!.assumingMemoryBound(to: UInt8.self)
    let s = CVPixelBufferGetBytesPerRowOfPlane(theirs, pl), t = CVPixelBufferGetBytesPerRowOfPlane(four.image, pl)
    for y in 0..<(H >> pl) { for x in 0..<W { let d = abs(Int(p[y * s + x]) - Int(q[y * t + x])); most[pl] = max(most[pl], d); different[pl] += d > 0 ? 1 : 0 } } }
  precondition(most[0] <= 1 && most[1] <= 1, "the colours are \(most) steps away from VideoToolbox's")
  let plain = config(nil), prepared = config(four)
  precondition(plain == prepared, "the streams describe themselves differently:\n\(plain)\n\(prepared)")
  halves()
  print("ok changes; on noise the colours differ by at most", most, "in", different, "of", [W * H, W * H / 2])
} }
