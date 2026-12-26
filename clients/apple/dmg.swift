// The window that the download opens as: the app, an arrow to Applications, and what to do.
//   swift clients/apple/dmg.swift VOLUME       the mounted volume, still writable, with Laminar.app and Applications on it
//   swift clients/apple/dmg.swift --picture F  only the background, as a file to look at
// Finder reads both from the volume: .background/window.tiff, and the places of the icons from .DS_Store. It has no
// tool to write that file, so this does, as Finder itself would (the format: a "Bud1" file of one block of records).
import AppKit

let size = CGSize(width: 640, height: 420), icon: CGFloat = 128
let app = CGPoint(x: 168, y: 188), folder = CGPoint(x: 472, y: 188)  // the icons' middles, from the top left

// MARK: The background, drawn for both kinds of display.

func draw(_ c: CGContext) {
  func colour(_ hex: Int, _ a: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: a)
  }
  func shade(_ from: Int, _ to: Int) -> CGGradient { CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: [colour(from), colour(to)] as CFArray, locations: nil)! }
  c.translateBy(x: 0, y: size.height); c.scaleBy(x: 1, y: -1)
  // Finder writes the icons' names in black, in dark mode too, so it stays light behind them.
  c.drawLinearGradient(shade(0xffffff, 0xd3e9f2), start: .zero, end: CGPoint(x: 0, y: size.height), options: [])
  // The four lines of Laminar's mark, as wide as the window: thin at both ends, with the light passing through their middle.
  for (i, strength) in [0.35, 0.55, 0.78, 1].enumerated() {
    let y = 334 + CGFloat(i) * 27, line = CGMutablePath(), left = -70 + CGFloat(i) * 6, right = size.width + 64 + CGFloat(i) * 6
    line.move(to: CGPoint(x: left, y: y))
    line.addCurve(to: CGPoint(x: right, y: y - 26), control1: CGPoint(x: left + 330, y: y + 46), control2: CGPoint(x: right - 400, y: y - 78))
    line.addCurve(to: CGPoint(x: left, y: y), control1: CGPoint(x: right - 350, y: y - 48), control2: CGPoint(x: left + 330, y: y + 74))
    line.closeSubpath()
    c.saveGState(); c.addPath(line); c.clip(); c.setAlpha(strength)
    c.drawLinearGradient(CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: [colour(0x0e8fb0), colour(0x22c3cb), colour(0x8cf8ef), colour(0x22c3cb), colour(0x0e8fb0)] as CFArray,
      locations: [0, 0.3, 0.52, 0.72, 1])!, start: CGPoint(x: left, y: y), end: CGPoint(x: right, y: y - 26), options: [])
    c.restoreGState()
  }
  let words = NSAttributedString(string: "Drag Laminar into Applications", attributes: [.font: NSFont.systemFont(ofSize: 23, weight: .semibold), .foregroundColor: NSColor(cgColor: colour(0x0c1833))!])
  let wide = words.size()
  NSGraphicsContext.saveGraphicsState()
  NSGraphicsContext.current = NSGraphicsContext(cgContext: c, flipped: true)
  words.draw(at: CGPoint(x: (size.width - wide.width) / 2, y: 50))
  NSGraphicsContext.restoreGraphicsState()
  // An arrow with the sweep of one line of Laminar's mark: thin where it begins, full before its point.
  let y = app.y - 4, from = app.x + icon / 2 + 26, to = folder.x - icon / 2 - 26, tip = CGPoint(x: to, y: y)
  let neck = to - 24, arrow = CGMutablePath()
  arrow.move(to: CGPoint(x: from, y: y + 5))
  arrow.addCurve(to: CGPoint(x: neck, y: y - 4.5), control1: CGPoint(x: from + 34, y: y + 13), control2: CGPoint(x: neck - 36, y: y - 6))
  arrow.addLine(to: CGPoint(x: neck - 5, y: y - 16))
  arrow.addQuadCurve(to: tip, control: CGPoint(x: tip.x - 14, y: y - 5))
  arrow.addQuadCurve(to: CGPoint(x: neck - 5, y: y + 16), control: CGPoint(x: tip.x - 14, y: y + 5))
  arrow.addLine(to: CGPoint(x: neck, y: y + 4.5))
  arrow.addCurve(to: CGPoint(x: from, y: y + 5), control1: CGPoint(x: neck - 34, y: y + 4), control2: CGPoint(x: from + 36, y: y + 20))
  arrow.closeSubpath()
  c.addPath(arrow); c.clip()
  c.drawLinearGradient(shade(0x7fdbe0, 0x0f9fb0), start: CGPoint(x: from, y: 0), end: CGPoint(x: to, y: 0), options: [])
}
func picture() -> Data {
  let sizes = [1, 2].map { scale -> NSBitmapImageRep in
    let r = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale, pixelsHigh: Int(size.height) * scale, bitsPerSample: 8,
      samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!.retagging(with: .sRGB)!
    r.size = size
    let g = NSGraphicsContext(bitmapImageRep: r)!
    draw(g.cgContext); g.flushGraphics()
    return r
  }
  return NSBitmapImageRep.representationOfImageReps(in: sizes, using: .tiff, properties: [.compressionMethod: NSBitmapImageRep.TIFFCompression.lzw.rawValue])!
}

// MARK: .DS_Store

extension Data {
  mutating func add(_ n: Int) { Swift.withUnsafeBytes(of: UInt32(truncatingIfNeeded: n).bigEndian) { append(contentsOf: $0) } }
  mutating func add(_ s: String) { append(contentsOf: s.utf8) }
}
/// One record: about the file NAME ("." is the window), CODE says what.
func record(_ name: String, _ code: String, _ kind: String, _ value: Data) -> Data {
  var d = Data(); d.add(name.utf16.count)
  for u in name.utf16 { d.append(UInt8(u >> 8)); d.append(UInt8(u & 255)) }
  d.add(code); d.add(kind); if kind == "blob" { d.add(value.count) }; d.append(value)
  return d
}
func plist(_ p: [String: Any]) -> Data { try! PropertyListSerialization.data(fromPropertyList: p, format: .binary, options: 0) }
func store(_ background: URL) throws -> Data {
  func place(_ p: CGPoint) -> Data { var d = Data(); d.add(Int(p.x)); d.add(Int(p.y)); d.add(-1); d.add(0xffff0000); return d }
  // The reference to the picture without macOS's own access token for it, which is nobody else's business.
  var one = Data(); one.add(1)
  var icons: [String: Any] = [
    "viewOptionsVersion": 1, "arrangeBy": "none", "iconSize": Double(icon), "textSize": 13.0, "gridSpacing": 100.0, "gridOffsetX": 0.0, "gridOffsetY": 0.0,
    "labelOnBottom": true, "showIconPreview": false, "showItemInfo": false, "backgroundType": 2,
    "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0]
  if let a = alias(background) { icons["backgroundImageAlias"] = a }  // Older Finders look here, newer ones at pBBk.
  let window: [String: Any] = [
    // Finder counts its title bar, 28 points, as part of the window.
    "WindowBounds": "{{300, 240}, {\(Int(size.width)), \(Int(size.height) + 28)}}", "ShowSidebar": false, "ContainerShowSidebar": false,
    "ShowToolbar": false, "ShowTabView": false, "ShowStatusBar": false, "ShowPathbar": false, "SidebarWidth": 0]
  // In the order of their names, then of their codes.
  let hidden = CGPoint(x: 900, y: 190), at = "Iloc"  // English
  let records = [
    record(".", "bwsp", "blob", plist(window)), record(".", "icvp", "blob", plist(icons)), record(".", "pBBk", "blob", try background.bookmarkData(options: .withoutImplicitSecurityScope)),
    record(".", "vSrn", "long", one), record(".background", at, "blob", place(hidden)), record(".VolumeIcon.icns", at, "blob", place(hidden)),
    record("Applications", at, "blob", place(folder)), record("Laminar.app", at, "blob", place(app))]  // English
  // Blocks begin at a multiple of their size, which is a power of two: 0 the table, 1 the tree's head, 2 the records.
  var leaf = Data(); leaf.add(0); leaf.add(records.count); records.forEach { leaf.append($0) }
  var bits = 12; while 1 << bits < leaf.count { bits += 1 }
  let starts = [2048, 32, max(4096, 1 << bits)], bitsOf = [11, 5, bits]
  var head = Data(); for n in [2, 0, records.count, 1, 4096] { head.add(n) }
  var table = Data(); table.add(3); table.add(0)
  for i in 0..<256 { table.add(i < 3 ? starts[i] | bitsOf[i] : 0) }
  table.add(1); table.append(4); table.add("DSDB"); table.add(1)
  // What is free: every power of two that the three blocks leave.
  var free = [[Int]](repeating: [], count: 32), next = 0
  func gap(_ from: Int, _ to: Int) { var p = from; while p < to { var b = p == 0 ? 30 : p.trailingZeroBitCount; while p + 1 << b > to { b -= 1 }; free[b].append(p); p += 1 << b } }
  for i in [1, 0, 2] { gap(next, starts[i]); next = starts[i] + 1 << bitsOf[i] }
  var p = next; while p < 1 << 31 { let b = p.trailingZeroBitCount; free[b].append(p); p += 1 << b }
  for f in free { table.add(f.count); f.forEach { table.add($0) } }
  var file = Data(); file.add(1); file.add("Bud1"); file.add(starts[0]); file.add(1 << bitsOf[0]); file.add(starts[0]); file.append(Data(count: 16))
  for (block, start) in [(head, starts[1]), (table, starts[0]), (leaf, starts[2])] { file.append(Data(count: 4 + start - file.count)); file.append(block) }
  file.append(Data(count: 4 + next - file.count))
  return file
}
/// macOS's old kind of reference to a file. Its calls are still there, but no longer in Swift's headers.
func alias(_ url: URL) -> Data? {
  let lib = dlopen("/System/Library/Frameworks/CoreServices.framework/CoreServices", RTLD_LAZY)
  typealias Ref = @convention(c) (UnsafePointer<CChar>, UnsafeMutableRawPointer, UnsafeMutableRawPointer?) -> Int32
  typealias New = @convention(c) (UnsafeRawPointer?, UnsafeRawPointer, UnsafeMutablePointer<UnsafeMutablePointer<UnsafeRawPointer>?>) -> Int16
  typealias Size = @convention(c) (UnsafeMutablePointer<UnsafeRawPointer>) -> Int
  guard let ref = dlsym(lib, "FSPathMakeRef"), let new = dlsym(lib, "FSNewAlias"), let size = dlsym(lib, "GetAliasSize") else { return nil }
  let folder = UnsafeMutableRawPointer.allocate(byteCount: 80, alignment: 8), file = UnsafeMutableRawPointer.allocate(byteCount: 80, alignment: 8)
  var handle: UnsafeMutablePointer<UnsafeRawPointer>?
  guard unsafeBitCast(ref, to: Ref.self)(url.deletingLastPathComponent().path, folder, nil) == 0, unsafeBitCast(ref, to: Ref.self)(url.path, file, nil) == 0,
    unsafeBitCast(new, to: New.self)(folder, file, &handle) == 0, let handle else { return nil }
  return Data(bytes: handle.pointee, count: unsafeBitCast(size, to: Size.self)(handle))
}

let arguments = CommandLine.arguments
if arguments.count == 3, arguments[1] == "--picture" {
  try picture().write(to: URL(fileURLWithPath: arguments[2]))
} else if arguments.count == 2 {
  let volume = URL(fileURLWithPath: arguments[1], isDirectory: true), hidden = volume.appendingPathComponent(".background")
  try FileManager.default.createDirectory(at: hidden, withIntermediateDirectories: true)
  let file = hidden.appendingPathComponent("window.tiff")
  try picture().write(to: file)
  try store(file).write(to: volume.appendingPathComponent(".DS_Store"))
  // The disk itself gets the app's icon: this file, and the mark in the disk's Finder information that says so.
  let icons = volume.appendingPathComponent("Laminar.app/Contents/Resources/Laminar.icns")
  try Data(contentsOf: icons).write(to: volume.appendingPathComponent(".VolumeIcon.icns"))
  var information = [UInt8](repeating: 0, count: 32); information[8] = 4
  guard setxattr(volume.path, "com.apple.FinderInfo", information, 32, 0, 0) == 0 else { perror("the disk's icon"); exit(1) }
} else {
  print("swift clients/apple/dmg.swift VOLUME | --picture FILE"); exit(2)
}
