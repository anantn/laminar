// Draws a picture as the viewer does, without a window, and compares a film
// that stays on the graphics chip under exact pixels with the same film copied
// out first. clients/apple/shader_test.sh runs it.
import CoreVideo
import Foundation
import Metal

let source = try! String(contentsOfFile: CommandLine.arguments[1], encoding: .utf8)
let shader = source.components(separatedBy: "\"\"\"")[1]
let device = MTLCreateSystemDefaultDevice()!, queue = device.makeCommandQueue()!
let library = try! device.makeLibrary(source: shader, options: nil)
let desc = MTLRenderPipelineDescriptor()
desc.vertexFunction = library.makeFunction(name: "plane")
desc.fragmentFunction = library.makeFunction(name: "composite")
desc.colorAttachments[0].pixelFormat = .bgra8Unorm
let pipeline = try! device.makeRenderPipelineState(descriptor: desc)
desc.vertexFunction = library.makeFunction(name: "edge")
desc.fragmentFunction = library.makeFunction(name: "strip")
let edges = try! device.makeRenderPipelineState(descriptor: desc)

setbuf(stdout, nil)
let w = 640, h = 384
func texture(_ format: MTLPixelFormat, _ w: Int, _ h: Int, _ bytes: [UInt8], _ row: Int) -> MTLTexture {
  let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: w, height: h, mipmapped: false)
  d.usage = [.shaderRead, .renderTarget]
  d.storageMode = .shared
  let t = device.makeTexture(descriptor: d)!
  if !bytes.isEmpty { t.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0, withBytes: bytes, bytesPerRow: row) }
  return t
}
func draw(_ canvas: MTLTexture, _ movie: MTLTexture, _ chroma: MTLTexture, matrix: UInt32, over: Bool,
          _ size: (Int, Int), margin: Int = 0) -> [UInt8] {
  let out = texture(.bgra8Unorm, size.0, size.1, [], 0), pass = MTLRenderPassDescriptor()
  pass.colorAttachments[0].texture = out
  pass.colorAttachments[0].storeAction = .store
  let buffer = queue.makeCommandBuffer()!, e = buffer.makeRenderCommandEncoder(descriptor: pass)!
  var matrix = matrix, over = over, view = SIMD4<Float>(0.5, 0.5, 1, 1), shift = SIMD2<Float>(0.5, 0.5)
  for (i, t) in [canvas, movie, chroma].enumerated() { e.setFragmentTexture(t, index: i) }
  e.setFragmentBytes(&view, length: 16, index: 0)
  e.setFragmentBytes(&matrix, length: 4, index: 1)
  e.setFragmentBytes(&shift, length: 8, index: 2)
  e.setFragmentBytes(&over, length: 1, index: 3)
  if margin > 0 {
    var rows = SIMD3<Float>(Float(margin), Float(size.1 - margin), Float(size.1))
    e.setRenderPipelineState(edges)
    for (i, t) in [canvas, movie, chroma].enumerated() { e.setVertexTexture(t, index: i) }
    e.setVertexBytes(&view, length: 16, index: 0)
    e.setVertexBytes(&matrix, length: 4, index: 1)
    e.setVertexBytes(&shift, length: 8, index: 2)
    e.setVertexBytes(&over, length: 1, index: 3)
    e.setVertexBytes(&rows, length: 16, index: 4)
    e.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4, instanceCount: 2)
    e.setViewport(MTLViewport(originX: 0, originY: Double(margin), width: Double(size.0),
                              height: Double(size.1 - 2 * margin), znear: 0, zfar: 1))
  }
  e.setRenderPipelineState(pipeline)
  e.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
  e.endEncoding()
  buffer.commit()
  buffer.waitUntilCompleted()
  precondition(buffer.status == .completed)
  var bytes = [UInt8](repeating: 0, count: size.0 * size.1 * 4)
  out.getBytes(&bytes, bytesPerRow: size.0 * 4, from: MTLRegionMake2D(0, 0, size.0, size.1), mipmapLevel: 0)
  return bytes
}

// One white dot on black above, equal widths of two greys below.
// Their weighted linear means are 0.001534 and 0.122304 (5 and 98 in sRGB).
let rows: [UInt8] = [255] + Array(repeating: 0, count: 31) + Array(repeating: 64, count: 16) + Array(repeating: 192, count: 16)
let grey = rows.flatMap { [$0, $0, $0, UInt8.max] }
let still = texture(.bgra8Unorm, 32, 2, grey, 128)
let empty = texture(.bgra8Unorm, 1, 1, [0, 0, 0, 0], 4)
let glass = draw(still, empty, empty, matrix: 0, over: true, (32, 34), margin: 16)
precondition(glass[(16 * 128)..<(18 * 128)].elementsEqual(grey), "the join must not change the desktop")
for i in 0..<(32 * 34) {
  precondition(glass[4 * i + 3] == 255, "transparent pixel")
  let row = i / 32
  if row < 7 || row >= 27 {
    for c in 0..<3 { precondition(abs(Int(glass[4 * i + c]) - (row < 7 ? 5 : 98)) <= 1, "strip colour") }
  }
}

// A soft film in NV12, and exact tiles, a line of words and holes over it.
var light = [UInt8](repeating: 0, count: w * h), colour = [UInt8](repeating: 0, count: w * h / 2)
for y in 0..<h { for x in 0..<w { light[y * w + x] = UInt8(60 + abs((x + y) % 256 - 128)) } }
for y in 0..<h / 2 { for x in 0..<w / 2 { colour[y * w + 2 * x] = UInt8(100 + x / 8); colour[y * w + 2 * x + 1] = UInt8(150 - y / 4) } }
func exact(_ x: Int, _ y: Int) -> Bool {
  (x / 64 + y / 64) % 3 == 0 || (200..<210).contains(y) && x / 5 % 2 == 0
}
var base = [UInt8](repeating: 0, count: w * h * 4)
for y in 0..<h { for x in 0..<w where exact(x, y) {
  let v: UInt8 = x % 3 == 0 ? 0 : 250
  base.replaceSubrange((y * w + x) * 4..<(y * w + x) * 4 + 4, with: [v, 255 - v, v, 255])
} }
let y = texture(.r8Unorm, w, h, light, w), uv = texture(.rg8Unorm, w / 2, h / 2, colour, w)
let canvas = texture(.bgra8Unorm, w, h, base, w * 4)
let film = draw(y, y, uv, matrix: 1, over: false, (w, h))
// The way until now: the film's own pixels, clear where the canvas shows.
var movie = film
for y in 0..<h { for x in 0..<w where exact(x, y) { movie.replaceSubrange((y * w + x) * 4..<(y * w + x) * 4 + 4, with: [0, 0, 0, 0]) } }
let copied = texture(.bgra8Unorm, w, h, movie, w * 4)

for size in [(w, h), (w * 7 / 4, h * 7 / 4), (w * 3 / 5, h * 3 / 5)] {
  let a = draw(canvas, y, uv, matrix: 1, over: true, size), b = draw(canvas, copied, copied, matrix: 0, over: true, size)
  var worst = 0, sum = 0, wrong = 0
  for i in 0..<size.0 * size.1 {
    let at = ((Float(i % size.0) + 0.5) / Float(size.0) * Float(w), (Float(i / size.0) + 0.5) / Float(size.1) * Float(h))
    let own = exact(Int(at.0), Int(at.1))
    for c in 0..<3 {
      let off = abs(Int(a[4 * i + c]) - Int(b[4 * i + c]))
      // Exact pixels filter as before. The film's edge now has its own neighbours.
      if own { wrong += off > 1 ? 1 : 0 } else { worst = max(worst, off); sum += off }
      if size == (w, h) && own { precondition(a[4 * i + c] == base[4 * i + c], "an exact pixel changed") }
    }
  }
  print("\(size.0)x\(size.1): film off by \(worst) at most, \(Float(sum) / Float(size.0 * size.1 * 3)) on average, \(wrong) exact values differ")
  precondition(wrong == 0 && worst <= 12 && sum < size.0 * size.1)
}
