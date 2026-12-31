// Draws a picture as the viewer does, without a window, and compares a film
// that stays on the graphics chip under exact pixels with the same film copied
// out first. clients/apple/shader_test.sh runs it.
// For the phone comparisons, from the worktree root:
// git show main:clients/apple/Surface.swift > target/main-Surface.swift
// target/shader-test clients/apple/Surface.swift target/main-Surface.swift
import CoreGraphics
import CoreText
import Foundation
import ImageIO
import Metal

let device = MTLCreateSystemDefaultDevice()!, queue = device.makeCommandQueue()!
struct Shader {
  let pipeline, edges: MTLRenderPipelineState
  let vertices: Int

  init(_ path: String, vertices: Int) {
    let source = try! String(contentsOfFile: path, encoding: .utf8)
    let shader = source.components(separatedBy: "\"\"\"")[1]
    let library = try! device.makeLibrary(source: shader, options: nil)
    func state(_ vertex: String, _ fragment: String) -> MTLRenderPipelineState {
      let desc = MTLRenderPipelineDescriptor()
      desc.vertexFunction = library.makeFunction(name: vertex)
      desc.fragmentFunction = library.makeFunction(name: fragment)
      desc.colorAttachments[0].pixelFormat = .bgra8Unorm
      return try! device.makeRenderPipelineState(descriptor: desc)
    }
    pipeline = state("plane", "composite")
    edges = state("edge", "strip")
    self.vertices = vertices
  }
}

let current = Shader(CommandLine.arguments[1], vertices: 2 * 65)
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
let full = SIMD4<Float>(0.5, 0.5, 1, 1)
func render(_ shader: Shader, _ out: MTLTexture, _ canvas: MTLTexture, _ movie: MTLTexture, _ chroma: MTLTexture,
            _ matrix: UInt32, _ over: Bool, _ viewport: Range<Int>?, _ transform: SIMD4<Float> = full,
            keyboard: Bool = false) -> Double {
  let pass = MTLRenderPassDescriptor()
  pass.colorAttachments[0].loadAction = keyboard ? .clear : .dontCare
  pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 1)
  pass.colorAttachments[0].texture = out
  pass.colorAttachments[0].storeAction = .store
  let buffer = queue.makeCommandBuffer()!, e = buffer.makeRenderCommandEncoder(descriptor: pass)!
  var matrix = matrix, over = over, view = transform, shift = SIMD2<Float>(0.5, 0.5)
  for (i, t) in [canvas, movie, chroma].enumerated() { e.setFragmentTexture(t, index: i) }
  e.setFragmentBytes(&view, length: 16, index: 0)
  e.setFragmentBytes(&matrix, length: 4, index: 1)
  e.setFragmentBytes(&shift, length: 8, index: 2)
  e.setFragmentBytes(&over, length: 1, index: 3)
  if let viewport {
    var rows = SIMD4<Float>(Float(viewport.lowerBound), Float(viewport.upperBound), Float(out.height), Float(out.width))
    e.setRenderPipelineState(shader.edges)
    for (i, t) in [canvas, movie, chroma].enumerated() { e.setVertexTexture(t, index: i) }
    e.setVertexBytes(&view, length: 16, index: 0)
    e.setVertexBytes(&matrix, length: 4, index: 1)
    e.setVertexBytes(&shift, length: 8, index: 2)
    e.setVertexBytes(&over, length: 1, index: 3)
    e.setVertexBytes(&rows, length: 16, index: 4)
    e.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: shader.vertices, instanceCount: keyboard ? 1 : 2)
    e.setViewport(MTLViewport(originX: 0, originY: Double(viewport.lowerBound), width: Double(out.width),
                              height: Double(viewport.count), znear: 0, zfar: 1))
  }
  e.setRenderPipelineState(shader.pipeline)
  e.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
  e.endEncoding()
  buffer.commit()
  buffer.waitUntilCompleted()
  precondition(buffer.status == .completed)
  return (buffer.gpuEndTime - buffer.gpuStartTime) * 1e6
}
func draw(_ canvas: MTLTexture, _ movie: MTLTexture, _ chroma: MTLTexture, matrix: UInt32, over: Bool,
          _ size: (Int, Int), rows: Range<Int>? = nil, view: SIMD4<Float> = full, keyboard: Bool = false,
          shader: Shader = current) -> [UInt8] {
  let out = texture(.bgra8Unorm, size.0, size.1, [], 0)
  _ = render(shader, out, canvas, movie, chroma, matrix, over, rows, view, keyboard: keyboard)
  var bytes = [UInt8](repeating: 0, count: size.0 * size.1 * 4)
  out.getBytes(&bytes, bytesPerRow: size.0 * 4, from: MTLRegionMake2D(0, 0, size.0, size.1), mipmapLevel: 0)
  return bytes
}

// The strip above a uniform row keeps its colour, even under the camera.
let grey = ([UInt8](repeating: 64, count: 32) + [UInt8](repeating: 192, count: 32)).flatMap { [$0, $0, $0, UInt8.max] }
let still = texture(.bgra8Unorm, 32, 2, grey, 128)
let empty = texture(.bgra8Unorm, 1, 1, [0, 0, 0, 0], 4)
let glass = draw(still, empty, empty, matrix: 0, over: true, (32, 90), rows: 44..<46)
precondition(glass[(44 * 128)..<(46 * 128)].elementsEqual(grey), "the join must not change the desktop")
for i in 0..<(32 * 90) {
  precondition(glass[4 * i + 3] == 255, "transparent pixel")
  if i / 32 < 44 { precondition(abs(Int(glass[4 * i]) - 64) <= 1) }
  if i / 32 == 89 { precondition(glass[4 * i] <= 1) }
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

// Upright phone at 3x. Compare each channel with the desktop on its own side
// of the join, including at the two ends of every triangle strip.
let width = 1206, height = 2622, desktop = (62 * 3)..<(2622 - 44 * 3)
let phone = (width, height), pitch = width * 4
func seam(_ pixels: [UInt8], _ rows: Range<Int>, _ stride: Int) -> (step: Int, excess: Int) {
  var step = 0, excess = 0
  for (edge, offset) in [(rows.lowerBound, -stride), (rows.upperBound - 1, stride)] {
    for i in edge * stride..<(edge + 1) * stride where i % 4 != 3 {
      let c = Int(pixels[i])
      let jump = abs(c - Int(pixels[i + offset]))
      step = max(step, jump)
      excess = max(excess, jump - abs(c - Int(pixels[i - offset])))
    }
  }
  return (step, excess)
}

// Zoom and pan a film under exact tiles. Neither seam is a texture boundary.
for matrix: UInt32 in [0, 1, 2] {
  let view = SIMD4<Float>(0.4, 0.6, 2, 2), rows = 64..<(h + 64)
  func zoom(_ keyboard: Bool) -> [UInt8] {
    draw(canvas, matrix == 0 ? copied : y, matrix == 0 ? copied : uv, matrix: matrix, over: true,
         (w, h + 128), rows: rows, view: view, keyboard: keyboard)
  }
  let both = zoom(false), typing = zoom(true)
  let join = seam(both, rows, w * 4)
  print("zoom, matrix \(matrix): step \(join.step), excess \(join.excess)")
  precondition(join.excess <= 2)
  let foot = rows.upperBound * w * 4
  precondition(typing[..<foot] == both[..<foot])
  for i in foot..<typing.count { precondition(typing[i] == (i % 4 == 3 ? 255 : 0)) }
}

let previous = CommandLine.arguments.count > 2 ? Shader(CommandLine.arguments[2], vertices: 4) : nil
let output = URL(fileURLWithPath: "out/strips", isDirectory: true)
let space = CGColorSpace(name: CGColorSpace.sRGB)!
func bitmap(_ w: Int, _ h: Int) -> CGContext {
  CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4, space: space,
            bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)!
}
func save(_ image: CGImage, _ name: String, jpeg: Bool = false) {
  let path = output.appendingPathComponent(name)
  let dest = CGImageDestinationCreateWithURL(path as CFURL, (jpeg ? "public.jpeg" : "public.png") as CFString, 1, nil)!
  CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.96] as CFDictionary)
  precondition(CGImageDestinationFinalize(dest))
}

func fixture(_ name: String) -> MTLTexture {
  // The screenshot's fitted desktop occupies rows 188..<2488. Exclude its old strips.
  let count = desktop.count
  let ctx = bitmap(width, count), rect = CGRect(x: 0, y: 0, width: width, height: count)
  func fill(_ area: CGRect, _ grey: CGFloat) {
    ctx.setFillColor(gray: grey, alpha: 1)
    ctx.fill(area)
  }
  func photo(_ path: URL, x: Int, y: Int) {
    let source = CGImageSourceCreateWithURL(path as CFURL, nil)!
    let image = CGImageSourceCreateImageAtIndex(source, 0, nil)!
    ctx.draw(image.cropping(to: rect.offsetBy(dx: CGFloat(x), dy: CGFloat(y)))!, in: rect)
  }
  fill(rect, 0)
  switch name {
  case "Sonoma": photo(URL(fileURLWithPath: "/System/Library/Desktop Pictures/Sonoma.heic"), x: 2405, y: 3712)
  case "white": fill(rect, 1)
  case "black": break
  case "window":
    fill(rect, 0.08)
    fill(CGRect(x: 254, y: 0, width: 708, height: 885), 1)
  case "columns":
    for x in stride(from: 0, to: width, by: 16) { fill(CGRect(x: x, y: 0, width: 8, height: 320), 1) }
  case "pointer":
    fill(rect, 1)
    fill(CGRect(x: 600, y: 0, width: 12, height: 12), 0)
  case "pixel": fill(CGRect(x: 605, y: 0, width: 1, height: 1), 1)
  default: fatalError(name)
  }
  let input = texture(.bgra8Unorm, width, count, [], 0)
  input.replace(region: MTLRegionMake2D(0, 0, width, count), mipmapLevel: 0, withBytes: ctx.data!, bytesPerRow: pitch)
  return input
}

let cases = ["Sonoma", "window", "columns", "white", "black", "pixel", "pointer"]
let sheet = previous.map { _ in bitmap(width * 2, cases.count * 500) }
if previous != nil { try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true) }
func record(_ pixels: [UInt8], _ name: String, _ before: Bool) {
  guard let sheet else { return }
  let ctx = bitmap(width, height)
  pixels.withUnsafeBytes { ctx.data!.copyMemory(from: $0.baseAddress!, byteCount: $0.count) }
  let image = ctx.makeImage()!, label = name + (before ? "-before" : "-after")
  save(image, "\(label).png")
  let x = before ? 0 : width, y = sheet.height - 500 * (cases.firstIndex(of: name)! + 1)
  sheet.setFillColor(gray: 0.2, alpha: 1)
  sheet.fill(CGRect(x: x, y: y, width: width, height: 500))
  let title = NSAttributedString(string: label, attributes: [
    .init(kCTFontAttributeName as String): CTFontCreateWithName("Helvetica" as CFString, 20, nil),
    .init(kCTForegroundColorAttributeName as String): CGColor(gray: 1, alpha: 1)])
  sheet.textPosition = CGPoint(x: x + 12, y: y + 472)
  CTLineDraw(CTLineCreateWithAttributedString(title), sheet)
  for (start, dest, count) in [(0, 204, 254), (height - 200, 0, 200)] {
    let part = image.cropping(to: CGRect(x: 0, y: start, width: width, height: count))!
    sheet.draw(part, in: CGRect(x: x, y: y + dest, width: width, height: count))
  }
}

var inputs = [MTLTexture]()
for name in cases where previous != nil || name != "Sonoma" {
  let input = fixture(name)
  inputs.append(input)
  func picture(_ shader: Shader, strips: Bool = true) -> [UInt8] {
    draw(input, empty, empty, matrix: 0, over: true, phone, rows: strips ? desktop : nil, shader: shader)
  }
  let after = picture(current)
  let join = seam(after, desktop, pitch)
  let foot = desktop.upperBound * pitch
  func peak(from: Int) -> Int {
    var peak: UInt8 = 0
    for i in from..<after.count where i % 4 != 3 { peak = max(peak, after[i]) }
    return Int(peak)
  }
  let end = peak(from: after.count - pitch)
  print("\(name): step \(join.step), excess \(join.excess), end \(end), peak after 2 px \(peak(from: foot + 2 * pitch))")
  precondition(join.excess <= 2 && end <= 1)
  precondition(after == picture(current), "unstable strip")
  for i in stride(from: 3, to: after.count, by: 4) { precondition(after[i] == 255) }
  if name == "pixel" { precondition(after[foot + 605 * 4] >= 254 && peak(from: foot + 2 * pitch) == 0) }
  if name == "white" {
    precondition(after[..<(desktop.lowerBound * pitch)].min() == 255)
    for row in desktop.upperBound..<(height - 1) {
      let drop = Int(after[row * pitch]) - Int(after[(row + 1) * pitch])
      precondition((-1...4).contains(drop), "abrupt fade")
    }
  }
  if name == "black" { precondition(peak(from: 0) == 0) }
  if name == "columns" {
    // Equal black and white give 3/16 in weighted linear light, ~110 in
    // sRGB after 24 px of fade. Exclude the truncated kernels at the sides.
    let grey = (64..<(width - 64)).map { after[foot + 24 * pitch + 4 * $0] }
    print("columns: grey \(grey.min()!) to \(grey.max()!)")
    precondition(grey.min()! >= 90 && grey.max()! <= 128)
  }
  if name == "pointer" {
    // A dark pointer tip must not pull a smudge along below the desktop.
    let row = foot + 16 * pitch, dip = Int(after[row + 200 * 4]) - Int(after[row + 606 * 4])
    print("pointer: \(dip) darker under it")
    precondition(dip < 40)
  }
  if name == "window" {
    let mid = foot + 66 * pitch
    precondition(after[mid] < 20 && (120...130).contains(after[mid + 600 * 4]))
  }
  if let previous {
    let before = picture(previous)
    print("  main step \(seam(before, desktop, pitch).step)")
    precondition(before[(desktop.lowerBound * pitch)..<foot] == after[(desktop.lowerBound * pitch)..<foot])
    precondition(picture(current, strips: false) == picture(previous, strips: false))
    record(before, name, true)
    record(after, name, false)
  }
}
if let sheet { save(sheet.makeImage()!, "sheet.jpg", jpeg: true) }

if let previous {
  // Sideways phone, iPad and Duo, with film and exact tiles.
  for size in [(2622, 1206), (2064, 2752), (1742, 2536)] {
    let a = draw(canvas, y, uv, matrix: 1, over: true, size)
    let b = draw(canvas, y, uv, matrix: 1, over: true, size, shader: previous)
    precondition(a == b, "no-strip film changed")
  }
  print("desktop, repeat and no-strip comparisons byte-identical")
  let out = texture(.bgra8Unorm, width, height, [], 0)
  // Same target, paired inputs in alternating order, no CPU readback during timing.
  var samples = [[Double](), [Double]()]
  for i in 0..<1040 {
    let first = (i + i / inputs.count) % 2
    for j in [first, 1 - first] {
      let us = autoreleasepool {
        render(j == 0 ? previous : current, out, inputs[i % inputs.count], empty, empty, 0, true, desktop)
      }
      if i >= 40 { samples[j].append(us) }
    }
  }
  print("\(device.name), 1000 full frames each, GPU microseconds")
  for (name, times) in zip(["main", "change"], samples) {
    let sorted = times.sorted()
    print(name, String(format: "median %.2f, p99 %.2f", (sorted[499] + sorted[500]) / 2, sorted[989]))
  }
}
