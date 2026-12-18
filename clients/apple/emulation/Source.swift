import Accelerate
import AppKit

// Only linked into the signed, loopback, window-only fixture.
let epoch5 = Double(argument("--epoch")!)!
private let source = FileHandle(forWritingAtPath: Host.reportDirectory() + "/source.raw")!
private let nativeSource = FileHandle(forWritingAtPath: Host.reportDirectory() + "/source.bgra")!
private let sourceWriter = DispatchQueue(label: "native-source", qos: .utility)
private func saveNative(_ input: vImage_Buffer, _ timestamp: UInt64) {
  var pixels = Data(count: 8 + 1920 * 1080 * 4)
  pixels.withUnsafeMutableBytes { raw in
    raw.storeBytes(of: timestamp, as: UInt64.self)
    if input.rowBytes == 7680 {
      memcpy(raw.baseAddress! + 8, input.data, 7680 * 1080)
    } else {
      for y in 0..<1080 {
        memcpy(raw.baseAddress! + 8 + y * 7680, input.data + y * input.rowBytes, 7680)
      }
    }
  }
  sourceWriter.async { [pixels] in nativeSource.write(pixels) }
}
func recordSource(_ image: CVPixelBuffer, _ t: UInt64) {
  var input = vImage_Buffer(
    data: CVPixelBufferGetBaseAddress(image), height: 1080,
    width: 1920, rowBytes: CVPixelBufferGetBytesPerRow(image))
  var data = Data(count: 8 + 480 * 270 * 4)
  data.withUnsafeMutableBytes { p in
    p.storeBytes(of: t, as: UInt64.self)
    var dest = vImage_Buffer(data: p.baseAddress! + 8, height: 270, width: 480, rowBytes: 1920)
    saveNative(input, t)
    precondition(vImageScale_ARGB8888(&input, &dest, nil, 0) == 0)
  }
  source.write(data)
}

@MainActor final class Workload {
  static let shared = Workload()
  var x = 960, y = 540, keys = 0, drag = false
  var last = ""
  let load = flags.contains("--busy") ? Busy() : nil
  func input(_ a: Action, _ session: Session) {
    if a.kind == 1 || a.kind == 8 || (a.kind == 3 && a.phase == 2) {
      let type = a.kind == 3 ? "scroll6" : "motion6"
      let row = "\(type) \(a.input_seq) \(CACurrentMediaTime())\n"
      FileHandle.standardError.write(Data(row.utf8))
    }
    switch a.kind {
    case 8:
      x = Int(a.x) * 1919 / 65535
      y = Int(a.y) * 1079 / 65535
    case 1:
      x += Int(a.x)
      y += Int(a.y)
    case 6: drag = true
    case 7: drag = false
    case 4: keys += 1
    default: return
    }
    x = min(1919, max(0, x))
    y = min(1079, max(0, y))
    live_injected(session.handle)
    var meta = Sprite(width: 40, height: 40, hot_x: 20, hot_y: 20, desktop_w: 1920, desktop_h: 1080)
    var pixels = [UInt32](repeating: 0xffff_00ff, count: 1600)
    pixels.withUnsafeMutableBytes { raw in
      _ = live_sprite(session.handle, &meta, raw.baseAddress!.assumingMemoryBound(to: UInt8.self))
    }
    _ = live_pointer(session.handle, Float(x) / 1919, Float(y) / 1079)
  }
  let idle = CommandLine.arguments.contains("--idle-minute")
  func render(_ pages: Pages, _ elapsed: Double) {
    let t = idle ? (elapsed < 40 ? min(21, elapsed - 19) : min(40.99, elapsed - 12)) : elapsed
    guard !pages.web.isLoading else { return }
    if load?.update(pages, t) == true { return }
    let scene =
      t < 11
      ? "window-move"
      : t < 16
        ? "typing"
        : t < 23
          ? "scroll-code"
          : t < 28
            ? "window-move"
            : t < 31
              ? "terminal"
              : t < 34
                ? "wallpaper"
                : t < 37 ? "terminal" : "video"
    let tick =
      scene == "typing"
      ? keys
      : scene == "scroll-code"
        ? min(300, Int((t - 16) * 60))
        : scene == "video" ? min(449, Int((t - 37) * 30)) : 0
    let token = "\(scene)/\(tick)" + (scene == "window-move" && drag ? "/\(x)/\(y)/\(drag)" : "")
    guard last != token else { return }
    last = token
    if flags.contains("--retina-desktop") && scene != "video" {
      pages.web.evaluateJavaScript("desktop(\(t),\(tick),\(x),\(y))")
      return
    }
    if scene == "video" || scene == "wallpaper" {
      pages.present(5, scene == "wallpaper" ? 150 : tick * 2 % pages.index.count)
      return
    }
    if load == nil || t >= 28 { pages.player.removeFromSuperlayer() }
    let ms = scene == "scroll-code" ? 5000 + tick * 16 : 0
    var js = "void render({scene:'\(scene)',tick:\(tick),ms:\(ms)});"
    if scene == "window-move" {
      if drag {
        js +=
          "Object.assign(document.querySelector('.window').style,{left:'\(x-300)px',top:'\(y-25)px'});"
      }
    }
    pages.web.evaluateJavaScript(js)
  }
}
