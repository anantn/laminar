import GameController
import SwiftUI

extension Link {
  /// A key goes down or up on the computer, held as long as it is held here.
  /// `usage` is its USB number: 40 Return, 41 Escape, 42 Delete. A computer
  /// that can't hold keys gets those three as one press.
  func hold(_ usage: UInt16, down: Bool, pad: Bool = false) {
    guard physicalKeys else {
      guard down else { return }
      switch usage {
      case 40: key(13)
      case 41: key(53, special: true)
      case 42: key(8)
      default: break
      }
      return
    }
    guard keySources.change(usage, down: down, pad: pad) else { return }
    if down { heldHere[usage] = usage } else if heldHere.removeValue(forKey: usage) == nil { return }
    let flags = [227: 1, 231: 1, 226: 2, 230: 2, 224: 4, 228: 4, 225: 8, 229: 8] as [UInt16: UInt16]
    send(Action(kind: down ? 11 : 12, x: 0, y: 0, phase: 0, momentum: 0, key: usage,
                modifiers: heldHere.keys.reduce(0) { $0 | (flags[$1] ?? 0) }, input_seq: 0))
  }
  func letGo() {
    keySources = TVHolds()
    for usage in heldHere.keys { hold(usage, down: false) }
  }
}

/// A row in More that stays down while the remote is pressed.
struct TVHoldStyle: ButtonStyle {
  let changed: (Bool) -> Void
  func makeBody(configuration: Configuration) -> some View {
    TVKeyStyle.row.makeBody(configuration: configuration)
      .onChange(of: configuration.isPressed) { changed(configuration.isPressed) }
      .onDisappear { changed(false) }
  }
}

extension Surface {
  @objc func cancelInput() {
    guard link.surface === self else { return }
    sendRemote(remotePad.cancel())
    releaseButtons()
    link.letGo()
  }
  override func didUpdateFocus(in context: UIFocusUpdateContext, with coordinator: UIFocusAnimationCoordinator) {
    super.didUpdateFocus(in: context, with: coordinator)
    if !isFocused { cancelInput() }
  }

  // Indirect UIKit touches preserve lift boundaries even at the center
  // of the remote. Extended controllers are polled separately.
  func installRemote() {
    #if FIXTURE
    if CommandLine.arguments.contains("--tv-typing") {
      isAccessibilityElement = true
      accessibilityIdentifier = "tv-picture"
    }
    #endif
    let pan = UIPanGestureRecognizer(target: self, action: #selector(slide))
    pan.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirect.rawValue)]
    addGestureRecognizer(pan)
    NotificationCenter.default.addObserver(self, selector: #selector(bindRemote),
      name: .GCControllerDidConnect, object: nil)
    NotificationCenter.default.addObserver(self, selector: #selector(disconnected(_:)),
      name: .GCControllerDidDisconnect, object: nil)
    bindRemote()
  }
  @objc private func disconnected(_ note: Notification) {
    // The worker releases an extended controller's own slot.
    guard link.surface === self, (note.object as? GCController)?.extendedGamepad == nil else { return }
    sendRemote(remotePad.cancel())
    remoteKey(41, false)
  }
  /// Whether a game controller is on: its B arrives as Back too.
  private var gamepad: Bool { GCController.controllers().contains { $0.extendedGamepad != nil } }
  /// A Bluetooth keyboard types on the computer. Its keys come here with their
  /// USB number; the remote's and a controller's buttons have none. The
  /// remote's Back is Escape. With a game controller on, it's read below.
  private func keys(_ presses: Set<UIPress>, _ down: Bool) -> Set<UIPress> {
    #if FIXTURE
    for p in presses {
      say("press \(down ? "down" : "up") type \(p.type.rawValue) key \(p.key.map { "\($0.keyCode.rawValue)" } ?? "none") focused \(isFocused)")
    }
    #endif
    return presses.filter {
      guard let key = $0.key else {
        if $0.type == .menu && (!gamepad || !down) { remoteKey(41, down) }
        return true
      }
      remoteKey(UInt16(clamping: key.keyCode.rawValue), down)
      return false
    }
  }
  #if FIXTURE
  func say(_ line: String) { FileHandle.standardError.write(Data("remote: \(line)\n".utf8)) }
  #endif
  override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    let rest = keys(presses, true)
    if !rest.isEmpty { super.pressesBegan(rest, with: event) }
  }
  override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    let rest = keys(presses, false)
    if !rest.isEmpty { super.pressesEnded(rest, with: event) }
  }
  override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    let rest = keys(presses, false)
    if !rest.isEmpty { super.pressesCancelled(rest, with: event) }
  }
  private func remoteKey(_ usage: UInt16, _ pressed: Bool) {
    guard link.surface === self, isFocused || !pressed else { return }
    link.hold(usage, down: pressed)
  }
  @objc private func bindRemote() {
    #if FIXTURE
    say("controllers \(GCController.controllers().map { "\($0.vendorName ?? "?") extended \($0.extendedGamepad != nil) micro \($0.microGamepad != nil)" })")
    #endif
    for controller in GCController.controllers() where controller.extendedGamepad == nil {
      controller.microGamepad?.buttonA.pressedChangedHandler = { [weak self] _, _, pressed in
        let time = CACurrentMediaTime()
        DispatchQueue.main.async {
          guard let self, self.isFocused, self.link.surface === self else { return }
          self.sendRemote(self.remotePad.button(pressed, at: time))
          if pressed { DispatchQueue.main.asyncAfter(deadline: .now() + RemotePad.hold) { [weak self] in self?.showReady() } }
        }
      }
      // Back, told apart from a game controller's B.
      controller.microGamepad?.buttonMenu.pressedChangedHandler = { [weak self] _, _, pressed in
        DispatchQueue.main.async { if let self, self.gamepad || !pressed { self.remoteKey(41, pressed) } }
      }
    }
  }
  #if FIXTURE
  func testTrackpad() {
    // An idle recognizer discards setTranslation. Supply the sampled
    // delta at the same boundary as a real indirect touch.
    let seq = inputSequence
    let installed = gestureRecognizers?.contains { $0 is UIPanGestureRecognizer } == true
    sendRemote(remotePad.button(true, at: 0))
    moveRemote(CGPoint(x: 12, y: -6), at: 0.01)
    let pending = buttons.isEmpty && inputSequence == seq
    moveRemote(CGPoint(x: bounds.width * 0.06, y: 0), at: 0.5)
    let dragged = buttons == [0] && inputSequence == seq + 1
    cancelInput()
    let ok = isFocused && installed && pending && dragged && buttons.isEmpty
    let message = ok ? "trackpad focus, drag and release" :
      "trackpad failed focus=\(isFocused) installed=\(installed) pending=\(pending) drag=\(dragged)"
    FileHandle.standardError.write(Data("\n\(message)\n".utf8))
  }
  #endif
  @objc private func slide(_ pan: UIPanGestureRecognizer) {
    let d = pan.translation(in: self)
    pan.setTranslation(.zero, in: self)
    guard isFocused, link.surface === self else {
      sendRemote(remotePad.cancel())
      return
    }
    moveRemote(d, at: CACurrentMediaTime())
    // A drag goes on until the clickpad comes up.
    if pan.state == .ended || pan.state == .cancelled { remotePad.lift() }
  }
  private func moveRemote(_ d: CGPoint, at time: Double) {
    sendRemote(remotePad.slide(d, at: time, view: bounds.width, desktop: desktopWidth))
  }
  private func sendRemote(_ effects: [RemotePad.Effect]) {
    for effect in effects {
      switch effect {
      case .down(let key): press(key)
      case .up(let key): press(key, down: false)
      case .move(let step): action(1, step)
      }
    }
    if !ring.isHidden && !remotePad.ready(at: CACurrentMediaTime()) { hideReady(clicked: effects.contains(.down(1))) }
  }
  /// The iPhone's sign of a right-click, here from when letting go makes one.
  private func showReady() {
    guard ring.isHidden, !pointer.isHidden, remotePad.ready(at: CACurrentMediaTime()) else { return }
    draw(ring, at: hotspot)
    ring.alpha = 1
    ring.transform = CGAffineTransform(scaleX: 0.32, y: 0.32)
    UIView.animate(withDuration: 0.25, delay: 0, usingSpringWithDamping: 0.55, initialSpringVelocity: 0) {
      self.ring.transform = .identity
    }
  }
  private func draw(_ halo: UIView, at center: CGPoint) {
    halo.isUserInteractionEnabled = false
    halo.transform = .identity
    halo.bounds = CGRect(x: 0, y: 0, width: 72, height: 72)
    halo.center = center
    halo.layer.cornerRadius = 36
    halo.layer.borderWidth = 5
    halo.layer.borderColor = UIColor.systemBlue.cgColor
    halo.layer.shadowOpacity = 0.8
    halo.layer.shadowRadius = 3
    halo.layer.shadowOffset = .zero
    halo.backgroundColor = .systemBlue.withAlphaComponent(0.12)
    halo.isHidden = false
  }
  private func hideReady(clicked: Bool) {
    ring.isHidden = true
    guard clicked else { return }
    let last = UIView()
    draw(last, at: ring.center)
    addSubview(last)
    UIView.animate(withDuration: 0.25, animations: {
      last.transform = CGAffineTransform(scaleX: 1.45, y: 1.45)
      last.alpha = 0
    }, completion: { _ in last.removeFromSuperview() })
  }
}
