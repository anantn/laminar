import UIKit
import UIKit.UIGestureRecognizerSubclass

// One recognizer on the window observes touch-downs even on the controls
// (to brake momentum), but only claims touches on the two input surfaces.
final class TouchInput: UIGestureRecognizer, UIGestureRecognizerDelegate {
  weak var surface: Surface?
  private weak var panel: UIView?
  private let touch = live_touch_new()!
  private var active = Set<UITouch>()
  private var timer: Timer?
  private var deadline: Double?
  private weak var lastPanel: UIView?
  private var direct = false
  private var panelSize = CGSize.zero
  private var ended = false
  /// A finger from a side edge, kept from the picture while it may be a pull
  /// of the quick menu: where and when it came down.
  private var pull: (touch: UITouch, at: CGPoint, time: Double)?
  /// It came down on the black, where only a pull counts in touch mode.
  private var pullOnly = false

  init(_ surface: Surface) {
    self.surface = surface
    super.init(target: nil, action: nil)
    delegate = self
  }
  deinit { live_touch_free(touch) }
  func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch)
    -> Bool
  {
    guard let surface, surface.link.surface === surface else { return false }
    feed(.interruptMomentum, at: touch.timestamp)
    guard var target = touch.view else { return false }
    // In pointer mode the black around the picture is trackpad as well, with
    // the picture's coordinates (only movement counts there). A pull of the
    // quick menu may start there in either mode.
    var only = false
    if target is PadView && target !== surface.link.pad {
      if surface.link.direct || target !== surface.link.backdrop {
        guard active.isEmpty, surface.link.menu.waiting || surface.link.menu.near(touch.location(in: nil)) else { return false }
        only = true
      }
      target = surface
    }
    guard target === surface || target === surface.link.pad else { return false }
    if active.isEmpty { pullOnly = only }
    if active.isEmpty { panel = target }
    return target === panel
  }
  override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
    guard let panel, !ended else { return }
    if active.isEmpty {
      select(panel)
      state = .began
      // A tap in the moment before the waiting menu's own layer lies over the
      // picture is the menu's too, not a click on the computer.
      if touches.count == 1, let t = touches.first, let menu = surface?.link.menu, menu.waiting || menu.down(t.location(in: nil)) {
        active.formUnion(touches)
        pull = (t, location(t, in: panel), event.timestamp)
        // Held still it is no pull: the picture gets it, for a hold there.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
          guard let self, let pull = self.pull, pull.touch === t, !menu.shown else { return }
          self.giveBack()
        }
        return
      }
    }
    if pull != nil {
      // A second finger: no pull, unless the menu is out already.
      if surface?.link.menu.shown == true { return }
      giveBack()
    }
    active.formUnion(touches)
    guard !pullOnly else { return }
    feed(.begin(active.map { location($0, in: panel) }), at: event.timestamp)
  }
  override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
    guard let panel, !ended else { return }
    if let pull {
      guard touches.contains(pull.touch), let menu = surface?.link.menu else { return }
      // Once open, a vertical turn chooses a spot.
      if menu.shown || Gestures.mayPull(from: pull.at, to: location(pull.touch, in: panel), in: panelSize) {
        if menu.moved(pull.touch.location(in: nil)) { return }
      }
      giveBack()
    }
    guard !pullOnly else { return }
    feed(.move(active.map { location($0, in: panel) }), at: event.timestamp)
  }
  override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
    if let pull, !ended, touches.contains(pull.touch) {
      if surface?.link.menu.up(pull.touch.location(in: nil)) == false {
        giveBack()
      } else {
        self.pull = nil
        ended = true
      }
    }
    if pullOnly { ended = true }
    // Commit on the first lift. Remaining fingers cannot start another tap.
    if !ended {
      // UIKit can deliver the last displacement only on lift. Flush it
      // before the reliable button-up, including a one-sample flick.
      if active.count == 1, let touch = active.first, let panel {
        feed(.move([location(touch, in: panel)]), at: event.timestamp)
      }
      ended = true
      feed(.end, at: event.timestamp)
    }
    active.subtract(touches)
    if active.isEmpty { state = .ended }
  }
  override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) { cancel() }
  /// The pull was none: the picture gets the finger from where it came down.
  private func giveBack() {
    guard let pull else { return }
    self.pull = nil
    surface?.link.menu.close()
    if !pullOnly { feed(.begin([pull.at]), at: pull.time) }
  }
  override func reset() {
    if pull != nil {
      pull = nil
      surface?.link.menu.close()
    }
    pullOnly = false
    if !active.isEmpty { feed(.cancel, at: CACurrentMediaTime()) }
    active.removeAll()
    ended = false
    super.reset()
  }
  func cancel() {
    if pull != nil {
      pull = nil
      surface?.link.menu.close()
    }
    feed(.cancel, at: CACurrentMediaTime())
    if !active.isEmpty {
      ended = true
      state = .cancelled
    }
  }
  private func location(_ touch: UITouch, in panel: UIView) -> CGPoint {
    var p = touch.location(in: panel)
    if let surface, panel === surface { p.y -= surface.pictureBounds.minY }
    return p
  }
  func select(_ target: UIView) {
    let mode = target === surface && surface?.link.direct == true
    if mode != direct || lastPanel !== target { cancel() }
    lastPanel = target
    direct = mode
    panelSize = (target as? Surface)?.pictureBounds.size ?? target.bounds.size
  }
  func feed(_ sample: Gestures.Sample, at time: Double) {
    let kind: Int32
    var points: [CGPoint] = []
    switch sample {
    case .begin(let p): kind = 0; points = p
    case .move(let p): kind = 1; points = p
    case .end: kind = 2
    case .cancel: kind = 3
    case .tick: kind = 4
    case .interruptMomentum: kind = 5
    }
    // The gestures and what they do are touch.rs's, as on Android; this
    // hands it the view, pointer and modifiers and sends what it made.
    guard let s = surface, s.link.surface === s else { return }
    let w = s.sprite.desktop_w > 1 ? Int(s.sprite.desktop_w) : s.width
    let h = s.sprite.desktop_h > 1 ? Int(s.sprite.desktop_h) : s.height
    var io = TouchIO(
      view: s.view, pointer: XY(x: s.predicted?.x ?? 0, y: s.predicted?.y ?? 0),
      has_pointer: s.predicted != nil, direct: direct, held: !s.ring.isHidden,
      modifiers: s.link.latchState, last_zoom: s.link.lastZoom,
      window: XY(x: Float(panelSize.width), y: Float(panelSize.height)),
      desktop_w: UInt32(max(1, w)), desktop_h: UInt32(max(1, h)), touch_scale: s.touchScale,
      controlling: s.link.controlling)
    let input = points.map { TouchPoint(x: $0.x, y: $0.y) }
    var actions = [Action](repeating: Action(), count: 64)
    var pulses = [TouchPulse](repeating: TouchPulse(), count: 16)
    var sent = 0, felt = 0
    let zoom = s.view.zoom
    let next = live_touch_feed(
      touch, &io, kind, input, input.count, time, &actions, actions.count, &sent, &pulses, pulses.count, &felt)
    #if !targetEnvironment(simulator)
    if kind != 1 || sent > 0 { s.link.flight?.touched(time) }
    #endif
    let deadline = next < 0 ? nil : next
    if deadline != self.deadline {
      timer?.invalidate()
      self.deadline = deadline
      if let deadline {
        let t = Timer(timeInterval: max(0.001, deadline - CACurrentMediaTime()), repeats: false) {
          [weak self] _ in
          self?.deadline = nil
          self?.feed(.tick, at: CACurrentMediaTime())
        }
        RunLoop.main.add(t, forMode: .common)
        timer = t
      }
    }
    s.link.latchState = io.modifiers
    s.link.lastZoom = io.last_zoom
    let moved = s.view.center != io.view.center
    s.view = io.view
    for var a in actions.prefix(sent) {
      if a.kind == 1 || a.kind == 8 {
        s.link.pointerInput += 1
        s.predicted = io.has_pointer ? SIMD2(io.pointer.x, io.pointer.y) : nil
        s.touched()
      }
      a.input_seq = s.inputSequence
      s.link.send(a)
    }
    for p in pulses.prefix(felt) {
      switch p.feel {
      case 0: s.feedback(p.button, held: false)
      case 1: s.feedback(p.button, held: true)
      case 2:
        s.ring.isHidden = true
        if s.link.controlling { UIImpactFeedbackGenerator(style: .soft).impactOccurred() }
      case 3:
        if s.link.controlling { UIImpactFeedbackGenerator(style: .light).impactOccurred() }
      case 9: s.link.toggleKeyboard.send()
      default: break  // 4, back to the whole picture: zoomChanged gives it
      }
    }
    if io.view.zoom != zoom { s.zoomChanged() } else if moved { s.redraw = true }
  }
}

extension Surface {
  func followPointer() {
    guard view.zoom > 1 || foot > 0, let predicted else { return }
    let previous = view.center
    view.follow(predicted)
    if view.center != previous { redraw = true }
  }
  func zoomChanged() {
    if view.zoom == 1 && link.zoomed {
      UISelectionFeedbackGenerator().selectionChanged()
    }
    if link.zoomed != (view.zoom > 1) { link.zoomed = view.zoom > 1 }
    #if !targetEnvironment(simulator)
    link.flight?.view(zoom: view.zoom, touch: link.direct)
    #endif
    redraw = true
  }
  func toggleFit() {
    if view.zoom > 1 {
      link.lastZoom = view.zoom
      view.reset()
    } else {
      view.zoom = link.lastZoom
      view.pan(to: predicted ?? view.center)
    }
    zoomChanged()
  }
  func feedback(_ button: UInt16, held: Bool) {
    let color: UIColor = button == 1 ? .systemBlue : .white
    if link.controlling && (held || button != 0) {
      UIImpactFeedbackGenerator(style: held ? .rigid : .medium).impactOccurred()
    }
    let halo = held ? ring : UIView()
    halo.isUserInteractionEnabled = false
    halo.frame = CGRect(x: 0, y: 0, width: 40, height: 40)
    halo.center = hotspot
    halo.layer.cornerRadius = 20
    halo.layer.borderWidth = 3
    halo.layer.borderColor = color.cgColor
    halo.layer.shadowOpacity = 0.8
    halo.layer.shadowRadius = 2
    halo.layer.shadowOffset = .zero
    halo.backgroundColor = color.withAlphaComponent(0.12)
    halo.isHidden = false
    if !held {
      addSubview(halo)
      halo.transform = CGAffineTransform(scaleX: 0.32, y: 0.32)
      UIView.animate(
        withDuration: 0.25,
        animations: {
          halo.transform = CGAffineTransform(scaleX: 1.45, y: 1.45)
          halo.alpha = 0
        }, completion: { _ in halo.removeFromSuperview() })
    }
  }
}

#if FIXTURE && targetEnvironment(simulator)
  // Replay at the same sample boundary as UITouch. Synthetic times keep
  // arbitration deterministic. Surface, prediction and the wire path are live.
  extension TouchInput {
    func replayHold() async {
      guard let s = surface, s.link.address == "127.0.0.1:49861" else { return }
      select(s)
      let now = CACurrentMediaTime()
      feed(.begin([CGPoint(x: 100, y: 100)]), at: now - 0.4)
      feed(.move([CGPoint(x: 120, y: 100)]), at: now)
      FileHandle.standardError.write(Data("ring ready\n".utf8))
      try? await Task.sleep(for: .seconds(5.25))
      guard !Task.isCancelled else { return }
      s.link.switchMode()
      precondition(s.ring.isHidden)
      FileHandle.standardError.write(Data("replay complete hold\n".utf8))
    }

    func replay(_ script: String) {
      guard let s = surface, s.link.address == "127.0.0.1:49861",
        let target = script == "half" ? s.link.pad : s,
        target.window != nil, target.bounds.width > 0
      else { return }
      select(target)
      let x = target.bounds.midX
      let y = target.bounds.midY
      let p = CGPoint(x: x, y: y)
      let delta: CGFloat = direct ? target.bounds.width * CGFloat(s.scale.x) / 4 : 20
      let q = CGPoint(x: x + delta, y: y)
      func pair(_ offset: CGFloat = 0, radius: CGFloat = 30) -> [CGPoint] {
        [CGPoint(x: x + offset - radius, y: y), CGPoint(x: x + offset + radius, y: y)]
      }
      let epoch = CACurrentMediaTime()
      func step(_ t: Double, _ sample: Gestures.Sample) { feed(sample, at: epoch + t) }
      step(0, .begin([p]))
      step(0.02, .move([CGPoint(x: x + 6, y: y)]))
      step(0.05, .end)
      step(0.15, .begin([CGPoint(x: x + 12, y: y)]))
      step(0.19, .end)
      step(0.5, .begin([p]))
      step(0.92, .end)
      step(1, .begin([p]))
      // Touch drags after a hold; a quick slide there scrolls.
      if direct { step(1.39, .tick) }
      step(direct ? 1.42 : 1.05, .move([q]))
      step(direct ? 1.45 : 1.1, .end)
      if !direct {
        step(1.5, .begin([p]))
        step(1.55, .end)
        step(1.65, .begin([p]))
        step(1.7, .move([q]))
        step(1.75, .cancel)
      }
      step(2, .begin(pair()))
      step(2.4, .move(pair(delta)))
      step(2.5, .end)
      step(3, .begin(pair() + [p]))
      step(3.1, .end)
      step(4, .begin(pair()))
      step(4.05, .end)
      step(4.4, .tick)
      step(5, .begin(pair()))
      step(5.05, .move(pair(24)))
      step(5.08, .end)
      step(5.09, .begin([p]))
      step(5.1, .cancel)
      s.link.toggleModifier(4)
      step(6, .begin([p]))
      step(6.1, .end)
      s.link.toggleModifier(8)
      s.link.toggleModifier(8, doubleTap: true)
      for key: UInt16 in [115, 119] { s.link.key(key, special: true) }
      s.link.toggleModifier(8)
      for key: UInt16 in [55, 116, 117, 121] { s.link.key(key, special: true) }
      step(7, .begin(pair()))
      step(7.08, .move(pair(radius: 60)))
      step(7.11, .end)
      precondition(s.link.zoomed)
      for t in [8.0, 8.15, 9.0, 9.15] {
        step(t, .begin(pair()))
        step(t + 0.05, .end)
      }
      precondition(s.link.zoomed)
      FileHandle.standardError.write(Data("replay complete \(script) \(target.bounds)\n".utf8))
    }
  }
#endif
