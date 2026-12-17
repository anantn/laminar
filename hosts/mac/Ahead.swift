import CoreMedia
import CoreVideo
import Metal

/// Work on a new picture that the graphics chip does while the last one is still
/// being coded: which squares changed, and the colours as the encoder wants
/// them. On an ultrawide the two take a third of the time a picture has.
final class Ahead: @unchecked Sendable {
  /// What is known about one capture. Nobody waits for it before it is needed.
  final class Work {
    let time: UInt64, image: CVPixelBuffer
    /// The last picture somebody took, if this knows every change since. Else 0.
    let from: UInt64
    fileprivate typealias Compared = (map: MTLBuffer, commands: MTLCommandBuffer)
    // This capture's changes, and those of the ones before it that nobody took.
    // Their pictures are gone: only the last one is ever coded.
    fileprivate let compared: [Compared]
    fileprivate init(_ time: UInt64, _ since: UInt64, _ image: CVPixelBuffer, _ mine: Compared, _ skipped: Work?) {
      (self.time, self.image) = (time, image)
      if let skipped, skipped.from == 0 || skipped.compared.count >= 4 {
        // Too long a wait to keep adding up. Laminar compares for itself.
        (from, compared) = (0, [mine])
      } else {
        (from, compared) = (skipped?.from ?? since, (skipped?.compared ?? []) + [mine])
      }
    }
    /// The changes since `from`, or nil while the chip is still at it.
    func changes() -> [UInt32]? {
      guard from != 0, compared.allSatisfy({ $0.commands.status == .completed }) else { return nil }
      var all = [UInt32](repeating: 0, count: compared[0].map.length / 4)
      for one in compared {
        let map = one.map.contents().assumingMemoryBound(to: UInt32.self)
        for i in all.indices { all[i] |= map[i] }
      }
      return all
    }
    var command: UnsafeRawPointer { UnsafeRawPointer(Unmanaged.passUnretained(compared.last!.commands).toOpaque()) }
  }

  private let queue: MTLCommandQueue
  private let pipe: MTLComputePipelineState
  private let textures: CVMetalTextureCache
  private let pool: CVPixelBufferPool
  private let width: Int, height: Int
  private var last: (CVPixelBuffer, UInt64)?
  private var running: [MTLCommandBuffer] = []

  /// BT.709 in video range with each colour sample from the first of its four
  /// pixels, as VideoToolbox does it (at most one step of 255 away on noise).
  private static let source = """
    #include <metal_stdlib>
    using namespace metal;
    kernel void ahead(texture2d<float, access::read> now [[texture(0)]],
        texture2d<float, access::read> before [[texture(1)]],
        texture2d<float, access::write> light [[texture(2)]],
        texture2d<float, access::write> colour [[texture(3)]],
        device atomic_uint *changed [[buffer(0)]], constant uint &across [[buffer(1)]],
        uint2 at [[thread_position_in_grid]]) {
      float4 p = now.read(at);
      if (any(p != before.read(at)))
        atomic_store_explicit(&changed[at.y / 64 * across + at.x / 64], 1, memory_order_relaxed);
      float y = dot(p.rgb, float3(0.2126, 0.7152, 0.0722));
      light.write(float4((16 + 219 * y) / 255), at);
      if ((at.x & 1) == 0 && (at.y & 1) == 0)
        colour.write(float4((128 + 224 * (p.b - y) / 1.8556) / 255, (128 + 224 * (p.r - y) / 1.5748) / 255, 0, 0), at / 2);
    }
    """

  init?(_ width: Int, _ height: Int) {
    var cache: CVMetalTextureCache?, buffers: CVPixelBufferPool?
    let picture = [
      kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
      kCVPixelBufferWidthKey: width, kCVPixelBufferHeightKey: height,
      kCVPixelBufferMetalCompatibilityKey: true, kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
    ] as CFDictionary
    guard width % 2 == 0, height % 2 == 0, let device = MTLCreateSystemDefaultDevice(),
      let queue = device.makeCommandQueue(),
      let code = try? device.makeLibrary(source: Self.source, options: nil).makeFunction(name: "ahead"),
      let pipe = try? device.makeComputePipelineState(function: code),
      CVMetalTextureCacheCreate(nil, nil, device, nil, &cache) == 0,
      CVPixelBufferPoolCreate(nil, nil, picture, &buffers) == 0
    else { return nil }
    (self.queue, self.pipe, textures, pool, self.width, self.height) = (queue, pipe, cache!, buffers!, width, height)
  }

  private func texture(_ image: CVPixelBuffer, _ plane: Int, _ format: MTLPixelFormat, _ part: Int = 1) -> CVMetalTexture? {
    var t: CVMetalTexture?
    CVMetalTextureCacheCreateTextureFromImage(nil, textures, image, nil, format, width / part, height / part, plane, &t)
    return t
  }

  /// `replaced` is a capture that nobody took. Nothing is done for the first
  /// picture after a rest: one key press shouldn't wake the graphics chip.
  func start(_ image: CVPixelBuffer, _ time: UInt64, replaced: Work?) -> Work? {
    let before = last
    last = (image, time)
    guard let (old, since) = before, time > since, time - since < 40_000_000,
      CVPixelBufferGetWidth(image) == width, CVPixelBufferGetHeight(image) == height,
      CVPixelBufferGetWidth(old) == width, CVPixelBufferGetHeight(old) == height
    else { return nil }
    // A game can keep the chip busy. Don't line up behind it.
    running.removeAll { $0.status == .completed || $0.status == .error }
    guard running.count < 3 else { return nil }
    var made: CVPixelBuffer?
    CVPixelBufferPoolCreatePixelBuffer(nil, pool, &made)
    let across = (width + 63) / 64, squares = across * ((height + 63) / 64)
    guard let made, let map = queue.device.makeBuffer(length: squares * 4, options: .storageModeShared),
      let now = texture(image, 0, .bgra8Unorm), let was = texture(old, 0, .bgra8Unorm),
      let light = texture(made, 0, .r8Unorm), let colour = texture(made, 1, .rg8Unorm, 2),
      let commands = queue.makeCommandBuffer(), let e = commands.makeComputeCommandEncoder()
    else { return nil }
    memset(map.contents(), 0, map.length)
    e.setComputePipelineState(pipe)
    nonisolated(unsafe) var used = [now, was, light, colour]
    for (i, t) in used.enumerated() { e.setTexture(CVMetalTextureGetTexture(t), index: i) }
    e.setBuffer(map, offset: 0, index: 0)
    var n = UInt32(across)
    e.setBytes(&n, length: 4, index: 1)
    e.dispatchThreads(
      MTLSize(width: width, height: height, depth: 1), threadsPerThreadgroup: MTLSize(width: 32, height: 16, depth: 1))
    e.endEncoding()
    nonisolated(unsafe) let hold = (old, image, made, textures)
    commands.addCompletedHandler { _ in
      // The textures go before the cache they came from. At the end of a session this can
      // be its last holder, and CoreVideo crashes if both go at once on two threads.
      used = []
      withExtendedLifetime(hold) {}
    }
    commands.commit()
    running.append(commands)
    // Only a capture this one was compared with, directly or through others, adds up.
    return Work(time, since, made, (map, commands), replaced?.time == since ? replaced : nil)
  }
}
