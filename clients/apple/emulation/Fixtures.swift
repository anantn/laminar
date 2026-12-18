import AppKit
import MetalKit
import WebKit

// Input is delivered only inside the owned view hierarchy. Never post a
// system key event, even if focus changes between validation and dispatch.
@MainActor final class Target {
  let window: PageWindow
  let screen: CGDirectDisplayID
  let scale: CGFloat
  var normalized = CGPoint.zero
  var point: CGPoint
  init(_ window: PageWindow, _ screen: CGDirectDisplayID, _ scale: CGFloat) {
    self.window = window
    self.screen = screen
    self.scale = scale
    point = CGPoint(x: window.frame.width / 2, y: window.frame.height / 2)
  }
  func apply(_ a: Action) -> Bool {
    guard !viewOnly, window.isVisible, window.isKeyWindow, NSApp.isActive,
      window.screen?.displayID == screen, window.frame == window.screen?.frame,
      window === Host.owned
    else { return false }
    let rect = window.contentView!.bounds
    let id = window.windowNumber
    if a.kind == 1 {
      point.x += CGFloat(a.x) * scale
      point.y += CGFloat(a.y) * scale
    }
    point.x = min(max(point.x, rect.minX + 5), rect.maxX - 5)
    point.y = min(max(point.y, rect.minY + 36), rect.maxY - 5)
    normalized = CGPoint(
      x: (point.x - rect.minX) / rect.width, y: (point.y - rect.minY) / rect.height)
    switch a.kind {
    case 1, 2:
      for type: CGEventType in a.kind == 1 ? [.mouseMoved] : [.leftMouseDown, .leftMouseUp] {
        let local = CGPoint(x: point.x - rect.minX, y: rect.maxY - point.y)
        guard
          let event = NSEvent.mouseEvent(
            with: NSEvent.EventType(rawValue: UInt(type.rawValue))!,
            location: local, modifierFlags: [], timestamp: CACurrentMediaTime(),
            windowNumber: Int(id),
            context: nil, eventNumber: 0, clickCount: a.kind == 1 ? 0 : 1,
            pressure: type == .leftMouseDown ? 1 : 0)
        else { return false }
        window.sendEvent(event)
      }
    case 3:
      let e = CGEvent(
        scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: a.y, wheel2: a.x,
        wheel3: 0)
      // Without a window number, NSEvent uses the primary display's
      // flipped coordinates for locationInWindow. Supply the local point.
      let local = CGPoint(x: point.x, y: rect.height - point.y)
      e?.location = CGPoint(x: local.x, y: CGDisplayBounds(CGMainDisplayID()).height - local.y)
      e?.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
      e?.setIntegerValueField(.scrollWheelEventScrollPhase, value: Int64(a.phase))
      e?.setIntegerValueField(.scrollWheelEventMomentumPhase, value: Int64(a.momentum))
      guard let e, let event = NSEvent(cgEvent: e) else { return false }
      // A wheel event made from CGEvent has no NSWindow. Hit-test in
      // local coordinates so secondary display origins cannot misroute it.
      window.scroll(event, at: local)
    case 4:
      guard let editor = Host.editor, window.firstResponder === editor else { return false }
      editor.apply(a.key)
    default: return false
    }
    return true
  }
}

final class Scratch: NSTextView {
  private var high: UInt16?
  func apply(_ key: UInt16) {
    if (0xd800...0xdbff).contains(key) {
      high = key
      return
    }
    defer { high = nil }
    switch key {
    case 8: deleteBackward(nil)
    case 13: insertNewline(nil)
    default:
      let units = high.map { [$0, key] } ?? [key]
      insertText(String(decoding: units, as: UTF16.self), replacementRange: selectedRange())
    }
    scrollRangeToVisible(selectedRange())
    window?.displayIfNeeded()
    if flags.contains("--verify-input") { print("Caret", selectedRange().location) }
  }
  func caret() -> CGPoint {
    guard let w = window else { return .zero }
    let r = w.convertFromScreen(firstRect(forCharacterRange: selectedRange(), actualRange: nil))
    return CGPoint(x: r.midX / w.frame.width, y: 1 - r.midY / w.frame.height)
  }
}

final class PageWindow: NSWindow {
  override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
    frameRect
  }
  override var canBecomeKey: Bool { true }
  override var canBecomeMain: Bool { true }
  private func observe(_ event: NSEvent) {
    if flags.contains("--verify-input")
      && [.mouseMoved, .leftMouseDown, .leftMouseUp, .scrollWheel].contains(event.type)
    {
      print(
        "Window input", event.type.rawValue, event.type == .scrollWheel ? event.phase.rawValue : 0,
        event.type == .scrollWheel ? event.momentumPhase.rawValue : 0)
    }
  }
  func scroll(_ event: NSEvent, at local: CGPoint) {
    observe(event)
    if flags.contains("--verify-input") {
      print("Wheel", event.locationInWindow, local, event.windowNumber)
    }
    contentView?.hitTest(local)?.scrollWheel(with: event)
  }
  override func sendEvent(_ event: NSEvent) {
    observe(event)
    super.sendEvent(event)
  }
}
@MainActor final class Pages {
  let window = PageWindow(
    contentRect: NSRect(x: 60, y: 80, width: 1280, height: 800),
    styleMask: flags.contains("--chrome") ? [.titled, .closable] : .borderless,
    backing: .buffered, defer: false)
  let web: WKWebView
  let videoHz = argument("--video-hz") == "60" ? 60 : 30
  let reel: Data
  let index: [[String: String]]
  var busy = false
  var last = ""
  init() throws {
    let local = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
      .appendingPathComponent("workloads")
    let path =
      FileManager.default.fileExists(atPath: local.path) || Bundle.main.bundleIdentifier == nil
      ? local : Bundle.main.resourceURL!.appendingPathComponent("workloads")
    reel = try Data(
      contentsOf: path.appendingPathComponent("media/reel.mjpeg"), options: .mappedIfSafe)
    index = try JSONDecoder().decode(
      [String: [[String: String]]].self,
      from: Data(contentsOf: path.appendingPathComponent("media/index.json")))["packets"]!
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    if flags.contains("--verify-input") {
      config.userContentController.addUserScript(
        WKUserScript(
          source:
            "window.observed=[]; for(let kind of ['mousemove','click','wheel'])addEventListener(kind,()=>observed.push(kind))",
          injectionTime: .atDocumentStart, forMainFrameOnly: true))
    }
    config.userContentController.addUserScript(
      WKUserScript(
        source: """
          const style=document.createElement('style');
          style.textContent=`
            pre,.logs { font-size:17px; line-height:22px }
            header small {display:none}
            @media(min-width:981px){ header {padding:0 65px} }
            .player,.player canvas { max-width:100%; height:auto }
            .player { margin:12px auto }
            @media(max-width:740px) and (orientation:portrait){
              header {height:112px;padding:56px 16px 0;gap:12px}
              .split {height:calc(100% - 112px)}
            }`;
          document.head.append(style);
          """, injectionTime: .atDocumentEnd, forMainFrameOnly: true))
    web = WKWebView(frame: window.contentView!.bounds, configuration: config)
    window.acceptsMouseMovedEvents = true
    window.contentView = web
    window.title = "Laminar • Local workloads"
    let pages = path.appendingPathComponent("pages")
    web.loadFileURL(pages.appendingPathComponent("index.html"), allowingReadAccessTo: pages)

  }
  // Keep the page clock independent of a busy encoder or network pump.
  nonisolated static func scene(_ elapsed: Double) -> Int {
    if mirrorTest && elapsed >= 38 { return 8 }
    if mirrorTest && elapsed >= 26 { return 7 }
    return elapsed < 4 ? 1 : elapsed < 10 ? 2 : elapsed < 15 ? 3 : elapsed < 20 ? 4 : 5
  }
  // The test player uses the same JPEGs and page canvas game at native
  // display cadence. The image reaches the encoder only through capture.
  let player = CAMetalLayer()
  lazy var queue = MTLCreateSystemDefaultDevice()!.makeCommandQueue()!
  var race: [Data] = []
  var decoded: [Int: CGImage] = [:]
  var requested = 0
  let decode = DispatchQueue(label: "game", qos: .userInitiated)
  func prime(_ tick: Int) {
    while requested < min(tick + 12, race.count) {
      let i = requested
      requested += 1
      let data = race[i]
      decode.async {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          let image = CGImageSourceCreateImageAtIndex(
            source, 0, [kCGImageSourceShouldCacheImmediately: true] as CFDictionary)
        else { return }
        DispatchQueue.main.async { self.decoded[i] = image }
      }
    }
  }
  var pending = false
  func prepareRace() {
    prime(0)
    guard !pending, race.count <= 360 else { return }
    pending = true
    web.evaluateJavaScript("runwayFrame(\(race.count))") { value, error in
      self.pending = false
      guard let encoded = value as? String, let frame = Data(base64Encoded: encoded) else {
        print("Game asset failed", error as Any)
        return
      }
      self.race.append(frame)
      self.prime(0)
      self.prepareRace()
    }
  }
  func present(_ scene: Int, _ tick: Int) {
    if player.superlayer == nil {
      web.wantsLayer = true
      player.device = queue.device
      player.framebufferOnly = false
      player.zPosition = 100
      web.layer!.addSublayer(player)
    }
    let game = scene == 8
    let image: CGImage
    if game {
      prime(tick)
      guard let ready = decoded.removeValue(forKey: tick) else {
        print("Missing game frame", tick)
        return
      }
      image = ready
    } else {
      let item = index[tick]
      let pos = Int(item["pos"]!)!
      let data = reel[pos..<(pos + Int(item["size"]!)!)]
      let source = CGImageSourceCreateWithData(data as CFData, nil)!
      image = CGImageSourceCreateImageAtIndex(source, 0, nil)!
    }
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    player.frame =
      scene == 9 ? CGRect(x: web.bounds.width - 448, y: web.isFlipped ? 0 : web.bounds.height - 252,
                          width: 448, height: 252) : scene == 4
      ? CGRect(
        x: (web.bounds.width - 640) / 2, y: web.isFlipped ? 68 : web.bounds.height - 428,
        width: 640, height: 360) : web.bounds
    let w = image.width
    let h = image.height
    player.drawableSize = CGSize(width: w, height: h)
    CATransaction.commit()
    guard let d = player.nextDrawable(), let buffer = queue.makeCommandBuffer() else { return }
    let pixels = queue.device.makeBuffer(length: w * h * 4, options: .storageModeShared)!
    let c = CGContext(
      data: pixels.contents(), width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
      space: CGColorSpaceCreateDeviceRGB(),
      bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
        | CGBitmapInfo.byteOrder32Little.rawValue)!
    c.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
    let blit = buffer.makeBlitCommandEncoder()!
    blit.copy(
      from: pixels, sourceOffset: 0, sourceBytesPerRow: w * 4, sourceBytesPerImage: w * h * 4,
      sourceSize: MTLSize(width: w, height: h, depth: 1), to: d.texture, destinationSlice: 0,
      destinationLevel: 0, destinationOrigin: MTLOrigin())
    blit.endEncoding()
    buffer.present(d)
    buffer.commit()
  }
  var playback: CADisplayLink?
  private var epoch = 0.0
  func play(from start: Double) {
    playback?.invalidate()
    decoded.removeAll()
    requested = 0
    last = ""
    epoch = start
    let display = window.displayLink(target: self, selector: #selector(refresh(_:)))
    if mirrorTest && videoHz == 60 {
      display.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 60, preferred: 60)
    }
    playback = display
    display.add(to: .main, forMode: .common)
  }
  @objc private func refresh(_ display: CADisplayLink) {
    #if EMULATE
      Workload.shared.render(self, display.targetTimestamp - epoch5)
    #else
    let elapsed = max(0, display.targetTimestamp - epoch)
    if mirrorTest && videoHz == 60 && elapsed >= 26 { prepareRace() }
    render(elapsed, Self.scene(elapsed))
    if elapsed >= (mirrorTest ? 44 : 26) && !busy { display.invalidate() }
    #endif
  }
  func render(_ time: Double, _ scene: Int) {
    guard !busy, !web.isLoading else { return }
    let start = [0, 0, 4, 10, 15, 20, 0, 26, 38][scene]
    let rate = [1, 12, 60, 8, videoHz, videoHz, 0, 2, videoHz][scene]
    let name = [
      "", "terminal", "scroll-code", "typing", "web-video", "fullscreen-video", "", "idle",
      "runway",
    ][scene]
    let seconds = min(scene == 2 ? 4.5 : scene == 7 ? 12 : 6, max(0, time - Double(start)))
    let tick = Int(seconds * Double(rate)) * (scene == 7 ? 6 : 1)
    let token = "\(scene)-\(tick)"
    if token == last { return }
    if mirrorTest { FileHandle.standardError.write(Data("page,\(scene),\(tick)\n".utf8)) }
    if mirrorTest && scene == 3 {
      FileHandle.standardError.write(Data("typing,\(tick),\(DispatchTime.now().uptimeNanoseconds)\n".utf8))
    }
    last = token
    if mirrorTest && videoHz == 60 && [4, 5, 8].contains(scene) {
      if scene == 4 && (player.superlayer == nil || tick % 60 == 0) {
        web.evaluateJavaScript(
          "void render({scene:'web-video',tick:\(tick),ms:\(1000*seconds),external:true})")
      }
      present(scene, tick)
      return
    }
    if player.superlayer != nil { player.removeFromSuperlayer() }
    busy = true
    var jpeg = ""
    if scene == 4 || scene == 5 {
      let item = index[(60 / videoHz) * tick]
      let pos = Int(item["pos"]!)!
      jpeg = reel[pos..<(pos + Int(item["size"]!)!)].base64EncodedString()
    }
    web.evaluateJavaScript(
      "void render({scene:'\(name)',tick:\(tick),ms:\(1000*seconds),jpeg:'\(jpeg)'})"
    ) { _, error in
      if let error { print(error) }
      self.busy = false
    }
  }
}
