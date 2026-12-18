@preconcurrency import Metal
import UIKit

@MainActor final class Driver {
  func nativePass(_ device: MTLDevice, _ w: Int, _ h: Int) -> MTLRenderPassDescriptor {
    let d = MTLTextureDescriptor.texture2DDescriptor(
      pixelFormat: .bgra8Unorm, width: w, height: h, mipmapped: false)
    d.usage = .renderTarget
    d.storageMode = .shared
    let pass = MTLRenderPassDescriptor()
    pass.colorAttachments[0].texture = device.makeTexture(descriptor: d)!
    pass.colorAttachments[0].loadAction = .dontCare
    pass.colorAttachments[0].storeAction = .store
    return pass
  }
  private nonisolated static let writer = DispatchQueue(label: "native-composite", qos: .utility)
  private nonisolated static let file: FileHandle = {
    let url = viewerDirectory.appendingPathComponent("composite.bgra")
    FileManager.default.createFile(atPath: url.path, contents: nil)
    return try! FileHandle(forWritingTo: url)
  }()
  nonisolated static func saveNative(_ texture: MTLTexture, _ ns: UInt64, _ group: DispatchGroup) {
    writer.async(group: group) {
      let w = texture.width, h = texture.height
      var pixels = Data(count: 8 + w * h * 4)
      pixels.withUnsafeMutableBytes { raw in
        raw.storeBytes(of: ns, as: UInt64.self)
        texture.getBytes(raw.baseAddress! + 8, bytesPerRow: w * 4,
                         from: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0)
      }
      file.write(pixels)
    }
  }
  let idle = CommandLine.arguments.contains("--idle-minute")
  let epoch = Double(argument("--epoch")!)!
  let marker = UIView()
  var previous = -1, keys = 0, dragging = false
  var scrolling = false
  var last = CGPoint(x: 960, y: 540)
  func tick(_ surface: Surface, _ now: Double) {
    let elapsed = now - epoch
    let frame = Int(elapsed * 60)
    guard frame >= 0, frame != previous, let win = surface.window else { return }
    previous = frame
    if marker.superview == nil {
      let box = surface.convert(surface.bounds, to: win)
      let w = box.width * CGFloat(surface.scale.x)
      let h = box.height * CGFloat(surface.scale.y)
      marker.frame = CGRect(x: box.midX - w / 2, y: box.midY - h / 2, width: w, height: h)
      marker.backgroundColor = .cyan
      win.addSubview(marker)
      NSLog("sync5 %.6f", now)
    }
    marker.isHidden = elapsed >= 0.25
    let t = idle ? elapsed - 19 : elapsed
    if idle && (elapsed < 30 || elapsed >= 41) { return }
    if (2..<10).contains(t) || (23..<28).contains(t) {
      let phase = (t < 10 ? t - 2 : t - 23).truncatingRemainder(dividingBy: 4)
      let a = min(phase, 4 - phase) * Double.pi
      let p = CGPoint(x: (960 + 430 * cos(a)).rounded(), y: (540 + 240 * sin(a)).rounded())
      if t >= 6 && t < 10 {
        surface.action(1, CGPoint(x: p.x - last.x, y: p.y - last.y))
      } else {
        surface.position(
          CGPoint(
            x: surface.bounds.width * (0.5 + (p.x / 1919 - 0.5) * CGFloat(surface.scale.x)),
            y: surface.bounds.height * (0.5 + (p.y / 1079 - 0.5) * CGFloat(surface.scale.y))))
      }
      last = p
      NSLog("motion6 %llu %.6f", surface.inputSequence, now)
      NSLog("finger5 %.6f %.0f %.0f", now, p.x, p.y)
    }
    // Exercise the actual cumulative scroll transport alongside the
    // time-driven scrolling page. The page timeline stays reproducible.
    if (16..<21).contains(t) {
      if !scrolling { surface.action(3, .zero, 1); scrolling = true }
      let seq = UInt64(frame)
      surface.link.send(Action(kind: 3, x: 0, y: 8, phase: 2, momentum: 0,
                               key: 0, modifiers: 0, input_seq: seq))
      NSLog("scroll6 %llu %.6f", seq, now)
    } else if scrolling {
      surface.action(3, .zero, 4)
      scrolling = false
    }
    let down = (5..<6).contains(t) || (9..<10).contains(t) || (23..<28).contains(t)
    if down != dragging {
      surface.action(down ? 6 : 7)
      dragging = down
    }
    if t >= 11.3 && t < 15.8 && Int((t - 11.3) * 8) >= keys {
      surface.link.key(65)
      keys += 1
      NSLog("key5 %.6f", now)
    }
  }
}
