import MetalKit
import SwiftUI

private let shader = """
  #include <metal_stdlib>
  using namespace metal;
  struct V { float4 position [[position]]; float2 uv; };
  vertex V plane(uint i [[vertex_id]]) {
      float2 p = float2((i << 1) & 2, i & 2);
      return {float4(p * float2(2,-2)+float2(-1,1),0,1),p};
  }
  float4 picture(float2 p, texture2d<float> canvas, texture2d<float> movie,
                 texture2d<float> chroma, uint matrix, float2 shift, bool over) {
      constexpr sampler s(filter::linear,address::clamp_to_edge);
      if (any(p < 0) || any(p > 1)) return float4(0,0,0,1);
      if (matrix != 0) {
          float luma = movie.sample(s,p).r;
          float y = (luma * 255.0 - 16.0) / 219.0;
          // In pixels, how far left and up of the middle of its four pixels a colour sample sits.
          float2 at = p + shift / float2(movie.get_width(), movie.get_height());
          float2 uv = (chroma.sample(s,at).rg * 255.0 - 128.0) / 224.0;
          float3 delta = matrix == 1
              ? float3(1.5748*uv.y,-0.18732*uv.x-0.46812*uv.y,1.8556*uv.x)
              : float3(1.402*uv.y,-0.344136*uv.x-0.714136*uv.y,1.772*uv.x);
          float3 film = saturate(y + delta);
          if (!over) return float4(film,1);
          // Exact tiles, words and edits lie over the picture and are clear
          // elsewhere. Each output pixel belongs to one of the two, and an
          // exact one filters only exact texels.
          uint2 size = uint2(canvas.get_width(), canvas.get_height());
          if (canvas.read(uint2(clamp(int2(p * float2(size)), int2(0), int2(size) - 1))).a <= 0.5)
              return float4(film,1);
          float2 t = p * float2(size) - 0.5;
          float2 f = fract(t);
          int2 o = int2(floor(t));
          float4 sum = 0;
          for (int k = 0; k < 4; k++) {
              int2 d = int2(k & 1, k >> 1);
              float4 c = canvas.read(uint2(clamp(o + d, int2(0), int2(size) - 1)));
              float w = (d.x ? f.x : 1 - f.x) * (d.y ? f.y : 1 - f.y);
              if (c.a > 0.5) sum += w * float4(c.rgb, 1);
          }
          return float4(sum.rgb / sum.a,1);
      }
      float4 b = canvas.sample(s,p);
      if (movie.get_width() == 1) return float4(b.rgb,1);
      if (movie.get_width() == canvas.get_width()) {
          // Exact patches over video. Each output pixel belongs to one layer
          // (nearest texel) and filters only that layer's texels, so the
          // canvas left stale under video never bleeds into patch edges.
          uint2 size = uint2(canvas.get_width(), canvas.get_height());
          float2 t = p * float2(size) - 0.5;
          float2 f = fract(t);
          int2 o = int2(floor(t));
          bool video = movie.read(uint2(clamp(int2(p * float2(size)), int2(0), int2(size) - 1))).a > 0.5;
          float3 sum = 0; float weight = 0;
          for (int k = 0; k < 4; k++) {
              int2 d = int2(k & 1, k >> 1);
              uint2 c = uint2(clamp(o + d, int2(0), int2(size) - 1));
              float w = (d.x ? f.x : 1 - f.x) * (d.y ? f.y : 1 - f.y);
              float4 m = movie.read(c);
              if (video) { sum += w * m.rgb; weight += w * m.a; }
              else { float e = w * (1 - m.a); sum += e * canvas.read(c).rgb; weight += e; }
          }
          return float4(weight > 0 ? sum / weight : b.rgb, 1);
      }
      // Legacy padded overlays are clipped to their visible extent.
      float2 q = p * float2(canvas.get_width(),canvas.get_height())
                   / (2*float2(movie.get_width(),movie.get_height()));
      float4 a = movie.sample(s,q);
      return float4(a.rgb+b.rgb*(1-a.a),1);
  }
  fragment float4 composite(V v [[stage_in]], texture2d<float> canvas [[texture(0)]],
                            texture2d<float> movie [[texture(1)]],
                            texture2d<float> chroma [[texture(2)]],
                            constant uint &matrix [[buffer(1)]], constant float4 &view [[buffer(0)]],
                            constant float2 &shift [[buffer(2)]], constant bool &over [[buffer(3)]]) {
      return picture((v.uv-0.5)/view.zw+view.xy, canvas, movie, chroma, matrix, shift, over);
  }

  struct Edge { float4 position [[position]]; float3 colour; float4 seam; };
  vertex Edge edge(uint i [[vertex_id]], uint bottom [[instance_id]],
                   texture2d<float> canvas [[texture(0)]], texture2d<float> movie [[texture(1)]],
                   texture2d<float> chroma [[texture(2)]], constant float4 &view [[buffer(0)]],
                   constant uint &matrix [[buffer(1)]], constant float2 &shift [[buffer(2)]],
                   constant bool &over [[buffer(3)]], constant float4 &rows [[buffer(4)]]) {
      // First and last visible pixel centres, through the picture's own filter.
      float y = 0.5 / (rows.y - rows.x);
      float v = ((bottom ? 1 - y : y) - 0.5) / view.w + view.y;
      float4 sum = 0;
      // A pair of vertices per column. Truncate the Gaussian at the visible sides.
      float x = float(i >> 1) / 64;
      float3 peak = 0, second = 0;
      const int taps = 32;
      // Wide enough that rocks or icons become soft light. Calmer under the camera.
      const float stride = rows.w * (bottom ? 0.0075 : 0.0165);
      for (int k = 0; k < taps; ++k) {
          float t = k + 0.5 - taps * 0.5;
          // Sample pixel centres, staggering the stride across fine stripes.
          float at = (floor(x * rows.w + stride * (t + fract(k * 0.618) - 0.5)) + 0.5) / rows.w;
          if (at < 0 || at > 1) continue;
          float u = (at - 0.5) / view.z + view.x;
          float3 c = picture(float2(u,v), canvas, movie, chroma, matrix, shift, over).rgb;
          // A single bright tap must not light up a whole column.
          second = max(second, min(peak, c));
          peak = max(peak, c);
          // Average in linear light. Neither a highlight nor a dark pointer may take over.
          float3 light = select(c / 12.92, pow((c + 0.055) / 1.055, 2.4), c > 0.04045);
          float weight = exp(-0.5 * t * t / 36) / (0.3 + dot(light, float3(0.2126, 0.7152, 0.0722)));
          sum += weight * float4(light, 1);
      }
      float3 mean = sum.rgb / sum.a;
      float3 rgb = select(12.92 * mean, 1.055 * pow(mean, 1.0 / 2.4) - 0.055, mean > 0.0031308);
      float height = bottom ? rows.z - rows.y : rows.x;
      float d = (i & 1) ? height : 0;
      float row = bottom ? rows.y + d : rows.x - d;
      // As zoom consumes the foot, don't squeeze a dark line into the last few pixels.
      float fade = bottom ? (d - 0.5) / max(height - 1, 44.0) : 0;
      return {float4(2 * x - 1, 1 - 2 * row / rows.z, 0, 1), min(rgb, second),
              float4((x - 0.5) / view.z + view.x, v, d, fade)};
  }
  fragment float4 strip(Edge e [[stage_in]], texture2d<float> canvas [[texture(0)]],
                        texture2d<float> movie [[texture(1)]], texture2d<float> chroma [[texture(2)]],
                        constant uint &matrix [[buffer(1)]], constant float2 &shift [[buffer(2)]],
                        constant bool &over [[buffer(3)]]) {
      float3 rgb = e.colour;
      float d = e.seam.z - 0.5;
      float2 dx = dfdx(e.seam.xy) * clamp(0.4 * d, 1.0, 2.5);
      if (d < 14) {
          float3 c = picture(e.seam.xy, canvas, movie, chroma, matrix, shift, over).rgb;
          // Match the seam exactly, but let a lone highlight die within two pixels.
          float3 l = picture(saturate(e.seam.xy - dx), canvas, movie, chroma, matrix, shift, over).rgb;
          float3 r = picture(saturate(e.seam.xy + dx), canvas, movie, chroma, matrix, shift, over).rgb;
          float3 median = clamp(c, min(l, r), max(l, r));
          float3 soft = clamp((l + 2 * c + r) / 4, min(median, rgb), max(median, rgb));
          c = mix(c, soft, smoothstep(0.0, 2.0, d));
          rgb = mix(c, rgb, smoothstep(0.0, 14.0, d));
      }
      // Stationary, achromatic dither breaks up 8-bit bands, even near black.
      float noise = fract(52.982 * fract(dot(e.position.xy, float2(0.06711056, 0.00583715))));
      return float4(rgb * (1 - smoothstep(0.0, 1.0, e.seam.w)) + (noise - 0.5) / 256, 1);
  }
  """
/// Trial of how many pictures may be on their way to the glass, alternating
/// by session so both meet the same evening's link. Both are queued: a
/// waiting picture is drawn as soon as one lands. Three: three drawables, two
/// on their way. Two: two drawables, one on its way, so less wait for a free
/// one. Waiting (main, until the Duo trial decides): one at a time, the newest
/// retried on the next tick. drawing.txt says which ran. Remove once decided.
enum DrawTrial {
  /// Duo trial builds set this to true.
  static let trial = false
  nonisolated(unsafe) static var queued = false
  nonisolated(unsafe) static var drawables = 2
  /// Called once per session, before its first picture.
  static func next() -> String {
    guard trial else {
      (queued, drawables) = (false, 2)
      return "waiting"
    }
    let n = UserDefaults.standard.integer(forKey: "trial.drawing") + 1
    UserDefaults.standard.set(n, forKey: "trial.drawing")
    (queued, drawables) = (true, n % 2 == 1 ? 3 : 2)
    return drawables == 3 ? "queued" : "queued2"
  }
  /// How many may be on their way before the next waits for one to land.
  static var ahead: Int { drawables - 1 }
}
#if os(tvOS)
/// The remote and a controller can hold the same key or mouse button.
struct TVHolds {
  private var remote: Set<UInt16> = [], controller: Set<UInt16> = []
  mutating func change(_ key: UInt16, down: Bool, pad: Bool) -> Bool {
    if pad {
      if down { controller.insert(key) } else { controller.remove(key) }
      return !remote.contains(key)
    }
    if down { remote.insert(key) } else { remote.remove(key) }
    return !controller.contains(key)
  }
}
#endif

final class Surface: MTKView, CAMetalDisplayLinkDelegate, MTKViewDelegate {
  var clockLink: CAMetalDisplayLink?
  var cache: CVMetalTextureCache?
  #if os(macOS)
  var locked = false
  var gameHolds = false  // A game there holds the mouse: its cursor is one clear pixel.
  let hostCursor = HostCursor()
  private var sizes: [Int] = []
  var byGame = false  // Locked for that, not by hand.
  var freed = false  // Released by hand, until a click or the game's next menu.
  /// Keys down now, and whether Command was down when they went down.
  var begun: [UInt16: Bool] = [:]
  private var keyUps: Any?
  override var acceptsFirstResponder: Bool { true }
  override var isFlipped: Bool { true }
  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    // AppKit gives no view the release of a key while Command is down: one held
    // since before Command would stay down on the computer.
    if let keyUps { NSEvent.removeMonitor(keyUps) }
    keyUps = window == nil ? nil : NSEvent.addLocalMonitorForEvents(matching: .keyUp) { [weak self] e in
      if let self, e.modifierFlags.contains(.command), e.window === window, window?.firstResponder === self { keyUp(with: e) }
      return e
    }
    cancelInput()
    // A picture that goes (disconnected, another computer) leaves the Mac's own arrow.
    if window == nil { NSCursor.arrow.set() }
    NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: nil)
    if let window {
      window.acceptsMouseMovedEvents = true
      #if os(macOS)
      FullPanel.take(window, link)
      #endif
      window.makeFirstResponder(self)
      trackCursor()
      NotificationCenter.default.addObserver(self, selector: #selector(cancelInput),
        name: NSWindow.didResignKeyNotification, object: window)
    }
    attach()
  }
  #else
  override func didMoveToWindow() {
    super.didMoveToWindow()
    attach()
  }
  #endif
  private func attach() {
    isPaused = true
    clockLink?.invalidate()
    clockLink = nil
    #if os(iOS)
    if touchInput.view != nil { touchInput.cancel() }
    touchInput.view?.removeGestureRecognizer(touchInput)
    #endif
    guard window != nil, let metal = layer as? CAMetalLayer else { return }
    #if os(iOS)
    window?.addGestureRecognizer(touchInput)
    #endif
    let clock = CAMetalDisplayLink(metalLayer: metal)
    clock.delegate = self
    clock.preferredFrameLatency = 1
    let hz = Float(link.gameHz > 0 ? link.gameHz : 120)
    clock.preferredFrameRateRange = CAFrameRateRange(minimum: min(60,hz), maximum: hz, preferred: hz)
    clock.add(to: .main, forMode: .common)
    clockLink = clock
  }
  #if !os(macOS)
  override func layoutSubviews() {
    super.layoutSubviews()
    redraw = true
  }
  /// How much of the picture's foot the keyboard covers, as a share of its
  /// height. What is typed into stays above it, as on Android (viewport.rs).
  var foot: Float = 0 {
    didSet {
      guard foot != oldValue else { return }
      if foot == 0 { sought = nil }
      show()
    }
  }
  /// Where the search that was opened there has its field, until the next touch.
  private(set) var sought: SIMD2<Float>?
  func touched() { sought = nil }
  func lookAtSearch() {
    sought = SIMD2(0.5, Float(LIVE_SEARCH_FIELD))
    if foot > 0 { show() } else if view.zoom > 1 { view.pan(to: sought!) }
    redraw = true
  }
  private func show() {
    let typed = focus.y >= 0 ? SIMD2(Float(focus.x), Float(focus.y)) : nil
    let at = typed ?? sought ?? predicted ?? SIMD2(0.5, 0.5)
    live_focus_view(&view, at.x, at.y, foot, 1)
    redraw = true
  }
  #endif
  let link: Link
  let width: Int, height: Int
  var focus = CGPoint(x: -1, y: -1)
  var pending: Sample?
  let commands: MTLCommandQueue
  let pipeline: MTLRenderPipelineState
  // Never replace shared storage until the GPU has finished reading it.
  final class Upload {
    var base: MTLTexture?
    var movie: MTLTexture?
    var reader: MTLCommandBuffer?
    var planes: [CVMetalTexture] = []
    var image: CVPixelBuffer?
    var matrix: UInt32 = 0
    var shift = SIMD2<Float>()
    var opaque = false
    var size = SIMD2<Float>(1, 1)
    var reusable: Bool {
      guard let reader else { return true }
      return reader.status == .completed || reader.status == .error
    }
  }
  let pool = [Upload(), Upload(), Upload(), Upload(), Upload()]
  var visible: Upload?
  private let computer: String?
  var view = live_view()
  var scale: SIMD2<Float> { view.scale }
  var pictureBounds: CGRect {
    #if os(iOS)
    if let strips { return strips.picture(in: bounds) }
    #endif
    return bounds
  }
  #if !os(macOS)
  let ring = UIView()
  #endif
  #if os(iOS)
  private let edgePipeline: MTLRenderPipelineState
  var strips: Strips? {
    didSet { if strips != oldValue { redraw = true } }
  }
  override func point(inside point: CGPoint, with event: UIEvent?) -> Bool {
    if strips != nil { return pictureBounds.contains(point) }
    return super.point(inside: point, with: event)
  }
  lazy var touchInput = TouchInput(self)
  override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none }
  func cancelInput() { touchInput.cancel() }
  #else
  // Keep a stationary click-drag alive past the host's two-second watchdog.
  // A game aims with one button while it fires with another.
  var buttons: Set<UInt16> = []
  #if os(macOS)
  /// The last event of a drag, and whether the host was asked what is in it.
  var dragged: NSEvent?, askedDrag = false
  #if UI_TEST
  /// Tests: gets the files in place of a drag.
  static var takes: ((DraggedOut) -> Void)?
  static var says: (String) -> Void = { _ in }
  #endif
  #endif
  private var heartbeat = 0.0
  func press(_ key: UInt16, down: Bool = true, modifiers: UInt16 = 0, pad: Bool = false) {
    #if os(tvOS)
    guard buttonSources.change(key, down: down, pad: pad) else { return }
    #endif
    guard down ? buttons.insert(key).inserted : buttons.remove(key) != nil else { return }
    action(down ? 6 : 7, key: key, modifiers: modifiers)
    if down { heartbeat = CACurrentMediaTime() + 0.5 }
  }
  func releaseButtons() {
    #if os(tvOS)
    padSince = CACurrentMediaTime()
    link.cancelControllers()
    buttonSources = TVHolds()
    if padScrolling { action(3, .zero, 4); padScrolling = false }
    #endif
    for key in buttons.sorted() { press(key, down: false) }
  }
  #endif
  #if os(tvOS)
  var remotePad = RemotePad()
  override var canBecomeFocused: Bool { true }
  private var buttonSources = TVHolds()
  private var padSince = CACurrentMediaTime()
  private var padScrolling = false
  func deskPad(_ actions: [Action], at time: Double) {
    guard time >= padSince, isFocused, !link.controlsOpen, link.active, !link.lost else { return }
    for a in actions {
      switch a.kind {
      case 6, 7: press(a.key, down: a.kind == 6, modifiers: a.modifiers, pad: true)
      case 11, 12: link.hold(a.key, down: a.kind == 11, pad: true)
      case 1, 3:
        if a.kind == 3 {
          if a.phase == 4 && !padScrolling { continue }
          padScrolling = a.phase != 4
        }
        action(a.kind, CGPoint(x: Int(a.x), y: Int(a.y)), a.phase, modifiers: a.modifiers)
      default: break
      }
    }
  }
  #endif
  var last = CACurrentMediaTime(), bytes: UInt64 = 0, count = 0
  var shown: UInt32 = 0
  private var lastCapture: UInt64 = 0
  private var spacing = Spacing()
  #if EMULATE
    let driver = Driver()
  #endif
  var redraw = false
  // Pictures handed over but not on the glass yet.
  var flying = Flying()
  // The generation last drawn again because the display dropped it.
  var retried: UInt32 = 0
  var pumped: UInt64 = 0, renderStart: UInt64 = 0
  var sprite = Sprite()
  var spritePixels = [UInt8]()
  var touchScale: UInt32 = 1
  let revision: Int
  var shapeVersion = 0
  var predicted: SIMD2<Float>? {
    get { link.prediction }
    set { link.prediction = newValue }
  }
  var inputSequence: UInt64 { link.pointerInput }
  #if !os(macOS)
  let pointer = UIImageView(frame: CGRect(x: 0, y: 0, width: 12, height: 12))
  #else
  let pointer = NSImageView(frame: CGRect(x: 0, y: 0, width: 12, height: 12))
  #endif
  #if !os(macOS)
  /// Nothing with session logs off, and never more than 64 MB and a launch's rows.
  static var file: FileHandle { live_logs(-1) == 1 ? rows : .nullDevice }
  private static let rows: FileHandle = {
    let url = viewerDirectory.appendingPathComponent("frames.csv")
    if (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0 > 64 << 20 { try? FileManager.default.removeItem(at: url) }
    if !FileManager.default.fileExists(atPath: url.path) {
      FileManager.default.createFile(atPath: url.path, contents: nil)
    }
    let f = (try? FileHandle(forWritingTo: url)) ?? .nullDevice
    _ = try? f.seekToEnd()
    return f
  }()
  #endif
  init(_ link: Link) {
    self.link = link
    revision = link.revision
    width = link.streamWidth
    height = link.streamHeight
    computer = link.selected?.id
    let gpu = MTLCreateSystemDefaultDevice()!
    commands = gpu.makeCommandQueue()!
    let library = try! gpu.makeLibrary(source: shader, options: nil)
    let desc = MTLRenderPipelineDescriptor()
    desc.vertexFunction = library.makeFunction(name: "plane")
    desc.fragmentFunction = library.makeFunction(name: "composite")
    desc.colorAttachments[0].pixelFormat = .bgra8Unorm
    pipeline = try! gpu.makeRenderPipelineState(descriptor: desc)
    #if os(iOS)
    desc.vertexFunction = library.makeFunction(name: "edge")
    desc.fragmentFunction = library.makeFunction(name: "strip")
    edgePipeline = try! gpu.makeRenderPipelineState(descriptor: desc)
    #endif
    super.init(frame: .zero, device: gpu)
    isPaused = true
    delegate = self
    preferredFramesPerSecond = link.gameHz > 0 ? link.gameHz : 120
    precondition(CVMetalTextureCacheCreate(nil, nil, gpu, nil, &cache) == kCVReturnSuccess)
    if let metal = layer as? CAMetalLayer {
      // Two may be on their way behind the one being scanned out. In a window
      // the compositor takes 20 ms or more, longer than a 60 Hz picture lasts,
      // so with one every picture waited for the last, and many were dropped.
      // Submit on generation change without waiting for a UI transaction.
      metal.maximumDrawableCount = DrawTrial.drawables
      metal.presentsWithTransaction = false
    }
    // Another size, or a new connection: the computer's last picture stays, whole
    // and fitted, until the first new one. A new display on Windows takes 4 s.
    if let before = link.surface, before.computer != nil, before.computer == computer, let last = before.visible {
      visible = last
      redraw = true
    }
    #if os(tvOS)
    link.surface?.cancelInput()
    #endif
    link.surface = self
    #if os(tvOS)
    installRemote()
    #endif
    #if os(iOS)
    isOpaque = true
    isMultipleTouchEnabled = true
    #endif
    #if !os(macOS)
    ring.isHidden = true
    addSubview(ring)
    pointer.backgroundColor = .white
    pointer.layer.borderWidth = 1.5
    pointer.layer.borderColor = UIColor.black.cgColor
    pointer.layer.cornerRadius = 6
    pointer.isUserInteractionEnabled = false
    #else
    pointer.imageScaling = .scaleAxesIndependently
    #endif
    pointer.isHidden = true
    addSubview(pointer)
  }
  var hotspot: CGPoint {
    let p = predicted ?? view.center
    let picture = pictureBounds
    return CGPoint(
      x: bounds.width * CGFloat((p.x - view.x) * scale.x + 0.5),
      y: picture.minY + picture.height * CGFloat((p.y - view.y) * scale.y + 0.5))
  }
  required init(coder: NSCoder) { fatalError() }
  var desktopWidth: Int { sprite.desktop_w > 1 ? Int(sprite.desktop_w) : width }
  func action(_ kind: Int32, _ point: CGPoint = .zero, _ phase: Int32 = 0, _ m: Int32 = 0, key: UInt16 = 0, modifiers: UInt16? = nil) {
    #if !os(tvOS)
    // What is typed or clicked beside the PC's own prompt isn't for its desktop.
    if link.lockedScreens.open { return }
    #endif
    if kind == 8 || kind == 1 {
      var p = predicted ?? SIMD2<Float>(repeating: 0.5)
      if kind == 8 {
        p = SIMD2(Float(point.x),Float(point.y)) / 65535
      } else {
        let h = sprite.desktop_h > 1 ? Int(sprite.desktop_h) : height
        p += SIMD2(Float(point.x.rounded())/Float(desktopWidth-1), Float(point.y.rounded())/Float(h-1))
      }
      predicted = SIMD2(min(1,max(0,p.x)), min(1,max(0,p.y)))
      #if os(iOS)
      touched()
      #endif
      link.pointerInput += 1
    }
    link.send(
      Action(
        kind: kind, x: Int32(point.x.rounded()), y: Int32(point.y.rounded()), phase: phase,
        momentum: m, key: key, modifiers: modifiers ?? link.modifiers, input_seq: inputSequence))
  }
  func unit(_ p: CGPoint) -> SIMD2<Float> {
    SIMD2(Float(p.x / max(1, bounds.width)), Float(p.y / max(1, bounds.height)))
  }
  @discardableResult func position(_ p: CGPoint) -> Bool {
    // The final drawable pixel is inside the view, never at bounds.maxY.
    // Snap the outer point to the endpoint, including fractional letterboxes.
    guard let q = view.touch(unit(p), size: bounds.size) else { return false }
    action(8, CGPoint(x: Double(q.x * 65535), y: Double(q.y * 65535)))
    return true
  }
  // A display-link drawable reserved in advance can throttle a 60 Hz
  // stream. Switch to MTKView's refresh clock for cursor/geometry changes and
  // acquire a drawable on demand as soon as a picture is ready.
  func drawReadyFrame() {
    guard window != nil else { return }
    if let clockLink {
      clockLink.invalidate()
      self.clockLink = nil
      isPaused = false
    }
    draw()
  }
  // Whether anyone can see this view. Nothing lands in a hidden window, and it needn't.
  private var seen: Bool {
    #if os(macOS)
    window?.occlusionState.contains(.visible) == true
    #else
    UIApplication.shared.applicationState == .active
    #endif
  }
  func landed(_ picture: Int, dropped: Bool = false) {
    flying.landed(picture)
    // A dropped picture leaves the older one on the glass until the next
    // arrives, up to half a second on a still desktop: draw it once more.
    if dropped && retried != shown {
      retried = shown
      redraw = true
    }
    if DrawTrial.queued && redraw && clockLink == nil { draw() }
  }
  func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) { redraw = true }
  /// In a new window (full screen) the display link has the pictures, and a tick
  /// of the view's own clock from before must not take one: macOS ends the app.
  func draw(in view: MTKView) { if clockLink == nil { render(nil) } }
  func metalDisplayLink(_ clock: CAMetalDisplayLink, needsUpdate update: CAMetalDisplayLink.Update) {
    render(update)
  }
  func render(_ update: CAMetalDisplayLink.Update?) {
    let now = CACurrentMediaTime()
    var path = ""
    var newSprite = false
    var picture: Link.Picture?
    // An outgoing view must not consume a new connection’s picture.
    // Its backing textures may have different dimensions after a resize.
    guard bounds.width > 0, bounds.height > 0, link.surface === self,
      var s = link.lock.withLock({ () -> Sample? in
      guard link.pumping, revision == link.run else { return nil }
      if now - last > 1 { path = link.currentPath }
      if shapeVersion != link.shapeVersion, let shape = link.shape {
        (sprite, spritePixels, touchScale) = shape
        shapeVersion = link.shapeVersion
        newSprite = true
      }
      picture = link.newest
      link.newest = nil
      return link.state
    }) else {
      // Between two connections the window can still change its size.
      if bounds.width > 0, bounds.height > 0, link.surface === self {
        fit(visible?.size)
        paint(update)
      }
      return
    }
    #if !os(iOS)
    if !buttons.isEmpty && now >= heartbeat {
      action(1)
      heartbeat = now + 0.5
    }
    #endif
    #if !os(tvOS)
    if s.locked == 1 || (link.controlling && s.controlling == 0) { link.lockedScreens.stopDesk() }
    #endif
    link.reportAdmin(s.admin_front != 0 && s.controlling != 0 && s.locked == 0, at: now)
    link.reportLocked(s.locked)
    if link.takesCopies != (s.takes_copies != 0) { link.takesCopies = s.takes_copies != 0 }
    if link.controlling != (s.controlling != 0) {
      link.controlling = s.controlling != 0
      if !link.controlling { cancelInput() }
      #if !os(tvOS)
      if link.controlling { link.lockedScreens.starts() }
      #endif
      #if os(macOS)
      showCursor()
      #endif
    }
    fit(picture == nil ? visible?.size : nil)
    #if EMULATE
      driver.tick(self, now)
    #endif
    #if os(iOS)
    let newFocus = CGPoint(x: CGFloat(s.focus_x), y: CGFloat(s.focus_y))
    if newFocus != focus {
      focus = newFocus
      if foot > 0 && focus.y >= 0 { show() }
    }
    #endif
    #if os(macOS)
    if newSprite { gameHolds = sprite.width == 1 && sprite.height == 1 && spritePixels.prefix(4).allSatisfy { $0 == 0 } }
    followGame()
    #endif
    if newSprite {
      let w = Int(sprite.width), h = Int(sprite.height)
      let provider = CGDataProvider(data: Data(spritePixels.prefix(w*h*4)) as CFData)!
      if let image = CGImage(width:w,height:h,bitsPerComponent:8,bitsPerPixel:32,bytesPerRow:w*4,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue:
          CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue),
        provider:provider,decode:nil,shouldInterpolate:true,intent:.defaultIntent) {
        #if !os(macOS)
        pointer.image = UIImage(cgImage:image)
        pointer.backgroundColor = .clear
        pointer.layer.borderWidth = 0
        #else
        pointer.image = NSImage(cgImage: image, size: .zero)
        #endif
      }
    }
    // Follow the host until this session's first local pointer move.
    if s.input_ack >= inputSequence || inputSequence == link.inputBase {
      predicted = s.pointer_x < 0 ? nil : SIMD2(s.pointer_x, s.pointer_y)
    }
    #if os(macOS)
    // The Mac's own cursor carries the computer's shape while the mouse is free
    // (HostCursor): the drawn one only while it is locked, never both.
    if sprite.desktop_w > 0, hostCursor.update(sprite: sprite, pixels: spritePixels, version: shapeVersion,
        unit: max(0.45, bounds.width * CGFloat(scale.x) / CGFloat(sprite.desktop_w))) { showCursor() }
    pointer.isHidden = predicted == nil || s.bytes == 0 || !HostCursor.drawn(locked: locked, controlling: link.controlling)
    hostCursor.note(drawn: !pointer.isHidden, own: HostCursor.own(locked: locked, controlling: link.controlling), shape: (sprite.width, sprite.height))
    #else
    pointer.isHidden = predicted == nil || s.bytes == 0
    #endif
    if predicted != nil {
      var origin = hotspot
      #if !os(macOS)
      if !ring.isHidden { ring.center = origin }
      #endif
      if pointer.image != nil {
        let unit = max(0.45, bounds.width * CGFloat(scale.x) / CGFloat(sprite.desktop_w))
        origin.x -= CGFloat(sprite.hot_x) * unit
        origin.y -= CGFloat(sprite.hot_y) * unit
        pointer.frame = CGRect(origin:origin,size:CGSize(width:CGFloat(sprite.width)*unit,
                                                         height:CGFloat(sprite.height)*unit))
      } else {
        pointer.frame.origin = CGPoint(x: origin.x - 6, y: origin.y - 6)
      }
    }
    if now - last > 1 {
      let kbps = Double(s.bytes - min(bytes, s.bytes)) * 0.008 / (now - last)
      link.hud = String(
        format: "%.1f ms · %.2f%% loss · %.0f kb/s · %.1f fps · %@", Double(s.rtt) / 1e6,
        Double(s.loss) / 100, kbps, Double(count) / (now - last),
        path)
      link.stats = Link.Stats(rtt: Double(s.rtt) / 1e6, loss: Double(s.loss) / 100, kbps: kbps,
        fps: Double(count) / (now - last), path: path, health: s.rough != 0 ? 1 : 2)
      last = now
      bytes = s.bytes
      count = 0
    }
    if let picture {
      s = picture.sample
      pumped = picture.pumped
      renderStart = UInt64(now * 1e9)
      guard let upload = pool.first(where: { slot in
        slot !== visible && slot.reusable
      }) else {
        // A final close or resize may have no successor. Give the picture
        // back to the one-slot mailbox unless newer pixels already arrived.
        link.lock.withLock {
          if link.pumping && revision == link.run && link.newest == nil {
            link.newest = picture
          }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.008) { [weak self] in
          self?.drawReadyFrame()
        }
        return
      }
      func update(_ slot: inout MTLTexture?, _ pixels: [UInt8], _ w: Int, _ h: Int) {
        if slot?.width != w || slot?.height != h || slot?.pixelFormat != .bgra8Unorm {
          let d = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: w, height: h, mipmapped: false)
          d.storageMode = .shared
          slot = device!.makeTexture(descriptor: d)!
        }
        pixels.withUnsafeBytes {
          slot!.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0,
                        withBytes: $0.baseAddress!, bytesPerRow: w * 4)
        }
      }
      upload.size = SIMD2(Float(width), Float(height))
      upload.opaque = s.opaque_movie != 0
      upload.planes.removeAll(keepingCapacity: true)
      upload.image = picture.surface
      upload.matrix = 0
      if let image = picture.surface {
        for i in 0...1 {
          var plane: CVMetalTexture?
          guard CVMetalTextureCacheCreateTextureFromImage(nil, cache!, image, nil,
            i == 0 ? .r8Unorm : .rg8Unorm, CVPixelBufferGetWidthOfPlane(image, i),
            CVPixelBufferGetHeightOfPlane(image, i), i, &plane) == kCVReturnSuccess,
            let plane else { return }
          upload.planes.append(plane)
        }
        let matrix = CVBufferCopyAttachment(image, kCVImageBufferYCbCrMatrixKey, nil) as? String
        upload.matrix = matrix == kCVImageBufferYCbCrMatrix_ITU_R_601_4 as String ? 2 : 1
        // Colour samples sit between two rows on the left unless the stream says otherwise.
        let place = CVBufferCopyAttachment(image, kCVImageBufferChromaLocationTopFieldKey, nil) as? String
        let centre = [kCVImageBufferChromaLocation_Center, kCVImageBufferChromaLocation_Top].contains(place as CFString?)
        let top = [kCVImageBufferChromaLocation_TopLeft, kCVImageBufferChromaLocation_Top].contains(place as CFString?)
        upload.shift = SIMD2(centre ? 0 : 0.5, top ? 0.5 : 0)
      } else {
        update(&upload.movie, picture.movie, max(1, Int(s.movie_width)), max(1, Int(s.movie_height)))
      }
      if !upload.opaque { update(&upload.base, picture.base, width, height) }
      // Cellular delivery can bunch adjacent pictures. Space an early
      // motion frame by at most half a capture interval. Newer pictures
      // can replace it, and edits and repairs never wait.
      let interval = Double(s.capture &- lastCapture) * 1e-9
      let moving = s.movie_width > 0 && s.generation < 0x8000_0000
      spacing.arrived(now, interval: moving ? interval : 0)
      // Making the picture ready took its part of the wait.
      let left = spacing.due - CACurrentMediaTime()
      if left > 0 {
        DispatchQueue.main.asyncAfter(deadline: .now() + left) { [weak self] in
          self?.drawReadyFrame()
        }
      }
      visible = upload
      pending = s
      redraw = true
    }
    paint(update)
  }
  #if os(macOS)
  /// In the detail log, in pixels: whether the picture has the whole display and is drawn 1:1.
  /// Drawn again without a new picture, the one before still counts.
  private func noteSizes(_ drawn: MTLTexture, _ picture: MTLTexture?) {
    guard let window, let screen = window.screen else { return }
    let s = window.backingScaleFactor, display = screen.frame.size
    let now = [display.width * s, display.height * s, bounds.width * s, bounds.height * s].map { Int($0.rounded()) }
      + [drawn.width, drawn.height, picture?.width ?? (sizes.isEmpty ? 0 : sizes[6]), picture?.height ?? (sizes.isEmpty ? 0 : sizes[7]), width, height, Int(FullPanel.strip(screen) * s), window.isFull ? FullPanel.has(window) ? 2 : 1 : 0]
    guard now != sizes else { return }
    sizes = now
    live_note("sizes,display \(now[0])x\(now[1]),view \(now[2])x\(now[3]),drawn \(now[4])x\(now[5]),picture \(now[6])x\(now[7]),asked \(now[8])x\(now[9]),beside camera \(now[10]),\(["window", "full screen", "whole display"][now[11]])")
  }
  #endif
  /// The last picture of another size keeps its own shape.
  private func fit(_ size: SIMD2<Float>?) {
    let size = size ?? SIMD2(Float(width), Float(height))
    if view.resize(ratio: Float(bounds.width / pictureBounds.height) * size.y / size.x) { redraw = true }
  }
  private func paint(_ update: CAMetalDisplayLink.Update?) {
    guard redraw, CACurrentMediaTime() >= spacing.due, let visible else { return }
    // Never block the main thread in nextDrawable. While two drawables wait
    // for the glass, keep the newest picture and draw it when one lands.
    // Trial (DrawTrial): the old way waited for one picture on its way, and
    // retried the newest on the next tick.
    if let metal = layer as? CAMetalLayer, metal.maximumDrawableCount != DrawTrial.drawables {
      metal.maximumDrawableCount = DrawTrial.drawables
    }
    if update == nil && flying.count(CACurrentMediaTime(), seen: seen) >= DrawTrial.ahead { return }
    guard let drawable = update?.drawable ?? currentDrawable else { return }
    let acquired = UInt64(CACurrentMediaTime() * 1e9)
    let pass = MTLRenderPassDescriptor()
    pass.colorAttachments[0].texture = drawable.texture
    pass.colorAttachments[0].loadAction = .dontCare
    pass.colorAttachments[0].storeAction = .store
    let y = visible.planes.first.flatMap(CVMetalTextureGetTexture)
    #if os(macOS)
    noteSizes(drawable.texture, y)
    #endif
    guard let overlay = y ?? visible.movie, let buffer = commands.makeCommandBuffer() else { return }
    var transform = SIMD4(view.x, view.y, scale.x, scale.y)
    var rows = 0..<drawable.texture.height
    #if os(iOS)
    if let strips {
      (rows, transform) = strips.viewport(height: drawable.texture.height, points: bounds.height, view: transform)
      // The keyboard clips the foot. Leave the hidden rows opaque black.
      if foot > 0 {
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 1)
      }
    }
    #endif
    func composite(_ pass: MTLRenderPassDescriptor, _ transform: SIMD4<Float>, viewport: Range<Int>? = nil) {
      let encoder = buffer.makeRenderCommandEncoder(descriptor: pass)!
      var transform = transform
      let canvas = visible.opaque ? overlay : visible.base
      let chroma = visible.planes.last.flatMap(CVMetalTextureGetTexture) ?? overlay
      encoder.setFragmentTexture(canvas, index: 0)
      encoder.setFragmentTexture(overlay, index: 1)
      encoder.setFragmentTexture(chroma, index: 2)
      var matrix = visible.matrix
      encoder.setFragmentBytes(&matrix, length: 4, index: 1)
      encoder.setFragmentBytes(&transform, length: 16, index: 0)
      var shift = visible.shift
      encoder.setFragmentBytes(&shift, length: 8, index: 2)
      var over = !visible.opaque
      encoder.setFragmentBytes(&over, length: 1, index: 3)
      #if os(iOS)
      if let viewport, viewport.lowerBound > 0 || (foot == 0 && viewport.upperBound < drawable.texture.height) {
        var limits = SIMD4<Float>(Float(viewport.lowerBound), Float(viewport.upperBound),
                                  Float(drawable.texture.height), Float(drawable.texture.width))
        encoder.setRenderPipelineState(edgePipeline)
        encoder.setVertexTexture(canvas, index: 0)
        encoder.setVertexTexture(overlay, index: 1)
        encoder.setVertexTexture(chroma, index: 2)
        encoder.setVertexBytes(&transform, length: 16, index: 0)
        encoder.setVertexBytes(&matrix, length: 4, index: 1)
        encoder.setVertexBytes(&shift, length: 8, index: 2)
        encoder.setVertexBytes(&over, length: 1, index: 3)
        encoder.setVertexBytes(&limits, length: 16, index: 4)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 2 * 65, instanceCount: foot > 0 ? 1 : 2)
      }
      if let viewport, viewport.count != drawable.texture.height {
        encoder.setViewport(MTLViewport(originX: 0, originY: Double(viewport.lowerBound), width: Double(drawable.texture.width),
                                        height: Double(viewport.count), znear: 0, zfar: 1))
      }
      #endif
      encoder.setRenderPipelineState(pipeline)
      encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
      encoder.endEncoding()
    }
    redraw = false
    visible.reader = buffer
    // Keep both CoreVideo wrappers alive even if rotation removes the view.
    if let image = visible.image {
      buffer.addCompletedHandler { [image, planes = visible.planes] _ in
        withExtendedLifetime((image, planes)) {}
      }
    }
    composite(pass, transform, viewport: rows)
    if let s = pending, s.generation != shown && s.id > 0 {
      let projection = Float(rows.count) / Float(height) * transform.w
      #if !os(macOS)
      let reference = Float(
        UIFont.systemFont(ofSize: 17).xHeight * (window?.screen.scale ?? contentScaleFactor))
      #else
      let reference = Float(NSFont.systemFont(ofSize: 17).xHeight * link.screenScale)
      #endif
      let readable = live_readable(s.x_height, projection, reference)
      let exact = s.exact & UInt32(readable)
      let pixels = s.x_height * projection
      lastCapture = s.capture
      spacing.drawn()
      shown = s.generation
      count += 1
      let row =
        "\(s.scene),\(s.id),\(s.generation),\(s.capture),\(s.arrival),\(s.decoded),\(s.offset),\(s.rtt),\(s.bytes),\(exact),\(s.loss)"
      let timing = ",\(pumped),\(renderStart),\(acquired)"
      #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
      let file = link.shown?.frames ?? FileHandle.nullDevice
      #else
      let file = Self.file
      #endif
      #if os(macOS)
      let outbox = live_logs(-1) == 1 ? link.shown?.outbox : nil
      #endif
      let presentations = link.presentations
      presentations.enter()
      #if !targetEnvironment(simulator)
      let submitted = UInt64(CACurrentMediaTime() * 1e9), generation = s.generation
      drawable.addPresentedHandler { [weak link] d in
        // 0 when the display dropped the picture.
        link?.seen(generation, submitted, UInt64(d.presentedTime * 1e9))
      }
      #endif
      #if EMULATE
        // Same shader and texture ownership, before screen scaling and cursor UI.
        let native = driver.nativePass(device!, width, height)
        composite(native, SIMD4(0.5, 0.5, 1, 1))
        let texture = native.colorAttachments[0].texture!
      #endif
      #if targetEnvironment(simulator)
        buffer.addCompletedHandler { _ in
          defer { presentations.leave() }
          let ns = UInt64(CACurrentMediaTime() * 1e9)
          #if EMULATE
            Driver.saveNative(texture, ns, presentations)
          #endif
          file.write(
            Data("\(row),\(ns),0,\(s.exact),\(pixels),\(reference),\(s.focus_exact)\n".utf8))
        }
      #else
        drawable.addPresentedHandler { d in
          defer { presentations.leave() }
          let t = d.presentedTime
          let ns = UInt64((t > 0 ? t : CACurrentMediaTime()) * 1e9)
          let line = "\(row),\(ns),\(t>0 ? 1:0),\(s.exact),\(pixels),\(reference),\(s.focus_exact)"
          try? file.write(contentsOf: Data((line + timing + "\n").utf8))
          #if os(macOS)
          // What goes to the host has the 17 columns that core/live/src/batch.rs packs.
          try? outbox?.write(contentsOf: Data((line + "\n").utf8))
          #endif
        }
      #endif
    }
    pending = nil
    let flight = flying.left(CACurrentMediaTime())
    #if targetEnvironment(simulator)
      buffer.addCompletedHandler { [weak self] _ in DispatchQueue.main.async { self?.landed(flight) } }
    #else
      drawable.addPresentedHandler { [weak self] d in
        let dropped = d.presentedTime == 0
        DispatchQueue.main.async { self?.landed(flight, dropped: dropped) }
      }
    #endif
    buffer.present(drawable)
    buffer.commit()
  }
}
#if !os(macOS)
struct Display: UIViewRepresentable {
  let link: Link
  func makeUIView(context: Context) -> Surface { Surface(link) }
  /// How much of the picture's foot the keyboard covers, as a share of its height.
  var foot: CGFloat = 0
  var strips: Strips?
  func updateUIView(_ v: Surface, context: Context) {
    #if os(iOS)
    v.strips = strips
    #endif
    v.foot = Float(foot)
  }
}
#if os(iOS)
extension Display: Animatable {
  var animatableData: CGFloat {
    get { foot }
    set { foot = newValue }
  }
}
#endif
#endif
