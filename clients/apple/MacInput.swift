import Carbon.HIToolbox
import Combine
import MetalKit
import SwiftUI
import UniformTypeIdentifiers

struct BesideWindow: Codable, Hashable {
  let computer: String
  let monitor: Computer.Monitor
}

@MainActor final class Sessions: ObservableObject {
  private(set) var idle = Link()
  private var unsaved: String?
  private var links: [String: Link] = [:]
  private var watching: [String: AnyCancellable] = [:]
  private var order: [Link] = []
  var front: Link? { order.last }
  private weak var lastWindow: NSWindow?
  var frontWindow: NSWindow? {
    if let lastWindow, lastWindow.isVisible, FullPanel.link(lastWindow)?.primary === front { return lastWindow }
    return front?.surface?.window
  }
  var open: OpenWindowAction?
  @Published private(set) var pairing: Computer?
  private var pending: [(computer: Computer, saved: Bool)] = []
  private var rate: AnyCancellable?

  init() { followRate() }
  private func followRate() {
    rate = idle.$gameHz.dropFirst().sink { [weak self] hz in
      guard let self else { return }
      for link in links.values { link.selectRate(hz) }
    }
  }

  func existing(_ id: String) -> Link? { links[id] }

  func link(_ id: String) -> Link {
    if let link = links[id] { return link }
    let link: Link
    if id == unsaved {
      link = idle
      idle = Link()
      idle.gameHz = link.gameHz
      followRate()
    } else { link = Link() }
    link.sessions = self
    link.streamID = id
    link.gameHz = idle.gameHz
    link.audio.inFront(false)
    links[id] = link
    // Published properties notify before the write. Compare what the list
    // actually draws after it, including just the displayed part of the RTT.
    var last = Row(link)
    watching[id] = link.objectWillChange.receive(on: DispatchQueue.main).sink { [weak self, weak link] in
      guard let self, let link, links[id] === link else { return }
      if let computer = link.pairRequest {
        link.pairRequest = nil
        open?(id: "viewer")
        pair(computer)
      }
      let now = Row(link)
      if last != now { last = now; objectWillChange.send() }
    }
    return link
  }

  private struct Row: Equatable {
    let active, waking, busy, forgotten, mustPair, away: Bool
    let loginWarning: String
    let state: LinkState
    let status: String
    let ms: Int?
    init(_ link: Link) {
      active = link.active
      waking = link.waking != nil
      busy = link.busyElsewhere
      forgotten = link.forgotten
      mustPair = link.mustPair
      away = link.away
      loginWarning = link.loginWarning
      state = link.linkState
      status = link.status
      ms = state == .streaming && link.stats.rtt > 0 ? Int(link.stats.rtt.rounded()) : nil
    }
  }

  // An edit keeps the Keychain account. Never give a new destination
  // the previous Link's clipboard, even if it is paired under that account.
  func edited(_ old: Computer, to new: Computer) {
    if old.address != new.address || old.route != new.route { forget(old.id) }
  }

  func forget(_ id: String) {
    pending.removeAll { $0.computer.id == id }
    watching[id] = nil
    links[id] = nil
  }

  func pair(_ computer: Computer, saved: Bool = true) {
    guard pairing == nil, !Link.pairingBusy else {
      if pairing?.id != computer.id && !pending.contains(where: { $0.computer.id == computer.id }) { pending.append((computer, saved)) }
      return
    }
    if let link = existing(computer.id), link.active || link.desired { nextPair(); return }
    // Pair again may replace the pin, even at the same address.
    if computer.paired { forget(computer.id) }
    if !saved { unsaved = computer.id }
    let link = link(computer.id)
    link.status = ""
    pairing = computer
  }

  func closedPair(_ link: Link) {
    guard pairing?.id == link.streamID else { return }
    if !link.active && link.desired { link.disconnect() }
    if !link.active {
      link.code = ""
      link.status = ""
      if let unsaved { forget(unsaved) }
    }
    unsaved = nil
    pairing = nil
    nextPair()
  }

  func nextPair() {
    objectWillChange.send()
    guard pairing == nil, !Link.pairingBusy, !pending.isEmpty else { return }
    let next = pending.removeFirst()
    pair(next.computer, saved: next.saved)
  }

  func changed(_ link: Link) {
    objectWillChange.send()
    if link.active {
      if order.isEmpty { focus(link) } else { order.insert(link, at: 0) }
      let delay = pairing?.id == link.streamID ? 0.6 : 0
      DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
        guard link.active else { return }
        link.finishingPair = false
        self?.open?(id: "stream", value: link.streamID)
      }
    } else {
      let wasFront = front === link
      order.removeAll { $0 === link }
      if wasFront {
        lastWindow = nil
        share(from: link)
      }
    }
  }

  func focus(_ picture: Link, window: NSWindow? = nil) {
    let link = picture.primary
    guard link.active, link.sessions === self else { return }
    lastWindow = window
    let old = front
    guard old !== link else { return }
    order.removeAll { $0 === link }
    order.append(link)
    share(from: old)
  }

  private func share(from previous: Link?) {
    previous?.audio.inFront(false)
    live_clipboard_front(front?.clipboardWindow ?? 0)
    front?.audio.inFront(true)
  }

  func target(_ key: Link?, list: Bool) -> Link? {
    if let key, key.active, key.primary.active, key.primary.sessions === self { return key }
    return list && order.count == 1 ? front : nil
  }
  var menu: Link? {
    let window = NSApp.keyWindow
    return target(FullPanel.link(window), list: window?.identifier?.rawValue.hasPrefix("viewer") == true)
  }
  func showMenu() {
    guard let link = menu else { return }
    link.surface?.window?.makeKeyAndOrderFront(nil)
    link.toggleControls.send()
  }
  func end() { menu?.primary.disconnect() }
}

extension NSEvent {
  var localWindowShortcut: Bool {
    modifierFlags.contains(.command) && ([12, 13, 46, 4, 43].contains(keyCode) ||
      (keyCode == 3 && modifierFlags.contains(.control)))
  }
  var wireFlags: UInt16 {
    (modifierFlags.contains(.command) ? 1 : 0) | (modifierFlags.contains(.option) ? 2 : 0)
      | (modifierFlags.contains(.control) ? 4 : 0) | (modifierFlags.contains(.shift) ? 8 : 0)
  }
}

/// The computer's cursor as this Mac's own: one
/// cursor, moved by macOS with no delay, in the shape and size the computer
/// shows. A clear shape (the computer hides its cursor, 1x1 or 2x2) is a clear
/// cursor; before the first shape, over the black bars and outside the picture
/// it is the Mac's own arrow. While the mouse is locked macOS hides it and the
/// computer's shape is drawn where the computer has its cursor.
final class HostCursor {
  private(set) var cursor: NSCursor?
  private var made: (version: Int, unit: CGFloat) = (-1, 0)
  static let clear = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
  /// For tests: where the last cursor came from (clear, system, edged, shape) and how often one was set.
  private(set) var source = ""
  private(set) var sets = 0
  /// The smallest scale of a computer's cursor: a picture shrunk into a small
  /// window would leave it too small to aim with.
  static let smallest: CGFloat = 0.75
  func update(sprite: Sprite, pixels: [UInt8], version: Int, unit: CGFloat) -> Bool {
    guard version != made.version || abs(unit - made.unit) > made.unit * 0.02 else { return false }
    made = (version, unit)
    cursor = make(sprite, pixels, max(Self.smallest, unit))
    if let dump = ProcessInfo.processInfo.environment["LAMINAR_CURSOR_DUMP"] { self.dump(dump, sprite, pixels, unit) }
    return true
  }
  func make(_ sprite: Sprite, _ pixels: [UInt8], _ unit: CGFloat) -> NSCursor? {
    let w = Int(sprite.width), h = Int(sprite.height)
    guard w > 0, h > 0, pixels.count >= w * h * 4 else { source = "none"; return nil }
    var bgra = Array(pixels.prefix(w * h * 4))
    // Clear: the computer hides its cursor (1x1 while a game holds the mouse, 2x2 otherwise).
    guard stride(from: 3, to: bgra.count, by: 4).contains(where: { bgra[$0] != 0 }) else { source = "clear"; return Self.clear }
    // Another Mac's own cursor: this Mac's is the same and sharp on every screen.
    if let same = Self.system(w, h, Int(sprite.hot_x), Int(sprite.hot_y), bgra) { source = "system"; return same }
    source = Self.edge(&bgra, w, h) ? "edged" : "shape"
    let provider = CGDataProvider(data: Data(bgra) as CFData)!
    guard let image = CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4,
      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue:
        CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue),
      provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent) else { return nil }
    // In points at the picture's scale; the pixels stay as they are for a sharp screen.
    let size = NSSize(width: CGFloat(w) * unit, height: CGFloat(h) * unit)
    let hot = NSPoint(x: min((CGFloat(sprite.hot_x) + 0.5) * unit, size.width - 0.5),
                      y: min((CGFloat(sprite.hot_y) + 0.5) * unit, size.height - 0.5))
    return NSCursor(image: NSImage(cgImage: image, size: size), hotSpot: hot)
  }
  /// A shape in one colour only, such as Windows' text bar that inverts what is
  /// under it (it comes as plain white), gets an edge of the other colour, so it
  /// shows on white and on black. Says whether it did.
  static func edge(_ p: inout [UInt8], _ w: Int, _ h: Int) -> Bool {
    var light = 0, dark = 0
    for i in stride(from: 0, to: p.count, by: 4) where p[i + 3] > 128 {
      let a = Int(p[i + 3]), y = (Int(p[i]) + Int(p[i + 1]) * 2 + Int(p[i + 2])) * 255 / (4 * a)
      // Only a grey shape: one in colour is the program's own look.
      if max(p[i], p[i + 1], p[i + 2]) - min(p[i], p[i + 1], p[i + 2]) > 40 { return false }
      if y > 160 { light += 1 } else if y < 96 { dark += 1 }
    }
    guard light + dark > 0, light == 0 || dark == 0 else { return false }
    let edge: UInt8 = light > 0 ? 0 : 255
    let solid = (0..<w * h).map { p[$0 * 4 + 3] > 128 }
    var out = p
    for y in 0..<h { for x in 0..<w where !solid[y * w + x] {
      var near = false
      for dy in -1...1 { for dx in -1...1 {
        let nx = x + dx, ny = y + dy
        if nx >= 0, ny >= 0, nx < w, ny < h, solid[ny * w + nx] { near = true }
      } }
      if near { let i = (y * w + x) * 4; out[i] = edge; out[i + 1] = edge; out[i + 2] = edge; out[i + 3] = 255 }
    } }
    p = out
    return true
  }
  /// This Mac's system cursors as a Mac host sends them (hosts/mac/Host.swift
  /// reportCursor: drawn at their size in points), to know them again.
  static let systems: [(cursor: NSCursor, w: Int, h: Int, hx: Int, hy: Int, px: [UInt8])] = {
    var list: [NSCursor] = [.arrow, .pointingHand, .iBeam, .iBeamCursorForVerticalLayout, .crosshair, .openHand, .closedHand,
      .operationNotAllowed, .dragCopy, .dragLink, .contextualMenu, .disappearingItem,
      .resizeLeft, .resizeRight, .resizeLeftRight, .resizeUp, .resizeDown, .resizeUpDown]
    if #available(macOS 15, *) {
      list += [.zoomIn, .zoomOut, .columnResize, .rowResize]
      for d: NSCursor.FrameResizeDirection.Set in [[.inward], [.outward], .all] {
        for p: NSCursor.FrameResizePosition in [.top, .bottom, .left, .right, .topLeft, .topRight, .bottomLeft, .bottomRight] {
          list.append(.frameResize(position: p, directions: d))
        }
      }
    }
    return list.compactMap { c in
      guard max(c.image.size.width, c.image.size.height) <= CGFloat(SPRITE_SIDE) else { return nil }
      let w = max(1, Int(c.image.size.width)), h = max(1, Int(c.image.size.height))
      guard let cg = c.image.cgImage(forProposedRect: nil, context: nil, hints: nil),
        let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
          space: CGColorSpaceCreateDeviceRGB(),
          bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
      else { return nil }
      ctx.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))
      let px = Array(UnsafeBufferPointer(start: ctx.data!.assumingMemoryBound(to: UInt8.self), count: w * h * 4))
      return (c, w, h, max(0, min(w - 1, Int(c.hotSpot.x))), max(0, min(h - 1, Int(c.hotSpot.y))), px)
    }
  }()
  static func system(_ w: Int, _ h: Int, _ hx: Int, _ hy: Int, _ px: [UInt8]) -> NSCursor? {
    for s in systems where s.w == w && s.h == h && s.hx == hx && s.hy == hy {
      var off = 0
      for i in 0..<px.count { off += abs(Int(px[i]) - Int(s.px[i])) }
      if off <= px.count * 2 { return s.cursor }
    }
    return nil
  }
  /// For proof: each shape as it came and as it is shown, with its numbers.
  private func dump(_ folder: String, _ sprite: Sprite, _ pixels: [UInt8], _ unit: CGFloat) {
    let dir = URL(fileURLWithPath: folder)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let n = (try? FileManager.default.contentsOfDirectory(atPath: folder).filter { $0.hasSuffix(".json") }.count) ?? 0
    let name = String(format: "%04d", n)
    let w = Int(sprite.width), h = Int(sprite.height)
    try? Data(pixels.prefix(w * h * 4)).write(to: dir.appendingPathComponent(name + ".bgra"))
    if let c = cursor, let tiff = c.image.tiffRepresentation { try? tiff.write(to: dir.appendingPathComponent(name + "-shown.tiff")) }
    let line: [String: Any] = ["w": w, "h": h, "hot_x": sprite.hot_x, "hot_y": sprite.hot_y, "desktop_w": sprite.desktop_w,
      "unit": unit, "source": source, "shown_w": cursor?.image.size.width ?? 0, "shown_h": cursor?.image.size.height ?? 0,
      "shown_hot_x": cursor?.hotSpot.x ?? 0, "shown_hot_y": cursor?.hotSpot.y ?? 0, "time": Date().timeIntervalSince1970]
    try? JSONSerialization.data(withJSONObject: line).write(to: dir.appendingPathComponent(name + ".json"))
  }
  /// For proof (LAMINAR_CURSOR_LOG): a line each time what is visible changes,
  /// the drawn cursor and this Mac's own, so a run can count states with two or none.
  static let log: FileHandle? = ProcessInfo.processInfo.environment["LAMINAR_CURSOR_LOG"].flatMap {
    FileManager.default.createFile(atPath: $0, contents: nil)
    return FileHandle(forWritingAtPath: $0)
  }
  private var noted = ""
  /// The drawn pointer shows where the computer's is: while the mouse is locked,
  /// and while this Mac only watches (its own mouse steers nothing there).
  static func drawn(locked: Bool, controlling: Bool) -> Bool { locked || !controlling }
  /// This Mac's cursor wears the computer's shape only while it steers, unlocked.
  static func own(locked: Bool, controlling: Bool) -> Bool { !locked && controlling }
  func note(drawn: Bool, own steering: Bool, shape: (UInt32, UInt32)) {
    guard let log = Self.log else { return }
    let own = steering && cursor !== Self.clear
    let drawn = drawn && source != "clear"
    let line = "drawn=\(drawn ? 1 : 0) own=\(own ? 1 : 0) steer=\(steering ? 1 : 0) shape=\(shape.0)x\(shape.1) source=\(source)"
    guard line != noted else { return }
    noted = line
    log.write(Data(String(format: "%.3f ", Date().timeIntervalSince1970).utf8) + Data((line + "\n").utf8))
  }
  /// What this Mac shows: the computer's cursor over the picture, else the arrow.
  func set(over picture: Bool) {
    let want = picture ? (cursor ?? .arrow) : .arrow
    if NSCursor.current !== want { want.set(); sets += 1 }
  }
}

/// With process switching off macOS takes no action, but still keeps the
/// events for its shortcuts. The keys themselves can still be read.
@MainActor final class FullScreenKeys {
  weak var surface: Surface?
  private static let queue = DispatchQueue(label: "full screen keys", qos: .userInteractive)
  private var timer: DispatchSourceTimer?
  private var flags: NSEvent.ModifierFlags = []
  private var shortcuts: [Int: Set<UInt16>] = [cmdKey: [48], cmdKey | shiftKey: [48]]
  private var allowed = Set<UInt16>(), polling = Set<UInt16>()
  private var watched = Set<UInt16>(), real = Set<UInt16>()
  private(set) var sending: NSEvent?

  init(_ surface: Surface) {
    self.surface = surface
    // A shortcut turned off in Settings comes through AppKit as usual.
    var list: Unmanaged<CFArray>?
    guard CopySymbolicHotKeys(&list) == noErr, let list,
      let keys = list.takeRetainedValue() as? [[String: Any]] else { return }
    for key in keys {
      guard key[kHISymbolicHotKeyEnabled] as? Bool == true, let code = key[kHISymbolicHotKeyCode] as? UInt16,
        let raw = key[kHISymbolicHotKeyModifiers] as? Int else { continue }
      let mods = raw & (cmdKey | controlKey | optionKey | shiftKey)
      if code == 49 && mods == cmdKey || (123...126).contains(code) && mods & ~shiftKey == controlKey {
        shortcuts[mods, default: []].insert(code)
      }
    }
  }

  func modifiers(_ now: NSEvent.ModifierFlags) {
    // Let go before the modifier, even if the finger is still on the key.
    for key in watched where !now.contains(key < 123 ? .command : .control) { changed(key, false) }
    flags = now
    let mods = (now.contains(.command) ? cmdKey : 0) | (now.contains(.control) ? controlKey : 0)
      | (now.contains(.option) ? optionKey : 0) | (now.contains(.shift) ? shiftKey : 0)
    allowed = shortcuts[mods] ?? []
    poll()
  }

  private func poll() {
    let codes = allowed.union(watched)
    guard polling != codes else { return }
    polling = codes
    timer?.cancel()
    timer = nil
    guard !codes.isEmpty else { real.removeAll(); return }
    // A key already down isn't a press. A key we sent still needs its release.
    var down = watched.union(codes.filter { CGEventSource.keyState(.combinedSessionState, key: $0) })
    let tick = DispatchSource.makeTimerSource(queue: Self.queue)
    timer = tick
    tick.schedule(deadline: .now() + .milliseconds(8), repeating: .milliseconds(8))
    tick.setEventHandler { [weak self, weak tick] in
      for code in codes {
        let pressed = CGEventSource.keyState(.combinedSessionState, key: code)
        if pressed == down.contains(code) { continue }
        if pressed { down.insert(code) } else { down.remove(code) }
        DispatchQueue.main.async {
          guard let self, let tick, self.timer === tick else { return }
          self.changed(code, pressed)
        }
      }
    }
    tick.resume()
  }

  func stop() {
    for key in watched { changed(key, false) }
    allowed.removeAll()
    poll()
  }

  /// Whichever saw the press first owns it through release.
  func duplicate(_ event: NSEvent) -> Bool {
    guard event !== sending else { return false }
    if watched.contains(event.keyCode) { return true }
    if event.type == .keyUp { real.remove(event.keyCode) }
    else if allowed.contains(event.keyCode) { real.insert(event.keyCode) }
    return false
  }

  func changed(_ code: UInt16, _ down: Bool) {
    if down {
      guard allowed.contains(code), !real.contains(code), watched.insert(code).inserted else { return }
    } else {
      real.remove(code)
      guard watched.remove(code) != nil else { return }
    }
    guard let surface else { return }
    let text = code == 48 ? (flags.contains(.shift) ? "\u{19}" : "\t") : code == 49 ? " "
      : ["\u{F702}", "\u{F703}", "\u{F701}", "\u{F700}"][Int(code) - 123]
    let event = NSEvent.keyEvent(with: down ? .keyDown : .keyUp, location: .zero, modifierFlags: flags,
      timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: surface.window?.windowNumber ?? 0,
      context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
    sending = event
    if down { surface.keyDown(with: event) } else { surface.keyUp(with: event) }
    sending = nil
    if !down && !allowed.contains(code) { poll() }
  }
}

extension Surface {
  private var fullKeys: FullScreenKeys? { FullPanel.keys?.surface === self ? FullPanel.keys : nil }
  /// The picture's own cursor area: cursorUpdate comes only while the mouse is
  /// over this view and nothing in front of it, such as the bar.
  func trackCursor() {
    for area in trackingAreas where area.owner === self && area.options.contains(.cursorUpdate) { removeTrackingArea(area) }
    addTrackingArea(NSTrackingArea(rect: .zero, options: [.cursorUpdate, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
  }
  /// Whether the mouse is over the picture itself, not its black bars or something in front.
  var mouseOverPicture: Bool {
    guard let window, window.isKeyWindow else { return false }
    let at = window.mouseLocationOutsideOfEventStream
    let p = convert(at, from: nil)
    guard bounds.contains(p), window.contentView?.hitTest(at).map({ $0 === self || $0.isDescendant(of: self) }) ?? false else { return false }
    return view.touch(unit(p), size: bounds.size) != nil
  }
  override func mouseExited(with e: NSEvent) {
    if !locked { NSCursor.arrow.set() }
  }
  override func cursorUpdate(with e: NSEvent) {
    guard !locked else { return }
    hostCursor.set(over: mouseOverPicture && link.controlling)
  }
  /// After a new shape or a new size, and on every move: the Mac's cursor follows at once.
  func showCursor() {
    guard !locked, window?.isKeyWindow == true else { return }
    let over = mouseOverPicture
    if over || bounds.contains(convert(window!.mouseLocationOutsideOfEventStream, from: nil)) { hostCursor.set(over: over && link.controlling) }
  }
  @objc func cancelInput() {
    fullKeys?.stop()
    link.clearLone()
    releaseButtons()
    // Every key held on the host goes up too (focus left, More opened).
    link.keysUp()
    unlock()
  }
  /// This Mac's own mouse, and whether it is over the picture of the window in use. Tests put theirs here.
  static var takeMouse: (Bool) -> Bool = { take in
    guard CGAssociateMouseAndMouseCursorPosition(take ? 0 : 1) == .success || !take else { return false }
    if take { NSCursor.hide() } else { NSCursor.unhide() }
    return true
  }
  static var mouseHere: (Surface) -> Bool = { s in
    guard let window = s.window, window.isKeyWindow, window.firstResponder === s else { return false }
    return s.bounds.contains(s.convert(window.mouseLocationOutsideOfEventStream, from: nil))
  }
  @discardableResult private func lock() -> Bool {
    guard !locked, link.controlling, Self.takeMouse(true) else { return locked }
    locked = true
    return true
  }
  private func unlock() {
    byGame = false
    guard locked else { return }
    _ = Self.takeMouse(false)
    locked = false
    showCursor()
  }
  /// The mouse goes with a game that holds it on the computer, and comes back
  /// with it: no button or key is let go for that.
  func followGame() {
    if !gameHolds {
      freed = false
      if byGame { unlock() }
    } else if !locked, !freed, !link.controlsOpen, !link.lockedScreens.open, Self.mouseHere(self) {
      byGame = lock()
    }
  }
  override func becomeFirstResponder() -> Bool {
    let took = super.becomeFirstResponder()
    if took { DispatchQueue.main.async { FullPanel.bars() } }
    return took
  }
  override func resignFirstResponder() -> Bool {
    cancelInput()
    FullPanel.bars(resigning: self)
    return super.resignFirstResponder()
  }
  /// This Mac's modifier keys and the bit that says each is down (left and
  /// right apart), by virtual key code.
  private static let sides: [UInt16: UInt] = [59: 0x1, 56: 0x2, 60: 0x4, 55: 0x8, 54: 0x10, 58: 0x20, 61: 0x40, 62: 0x2000]
  /// Whether a key goes as a key held on the host, or else as its text
  /// (input::as_key). With the mouse locked it is always a key: a game has it.
  func asKey(_ e: NSEvent) -> Bool {
    let text = Array((e.characters ?? "").utf16)
    return live_as_key(live_mac_usage(e.keyCode), text.count == 1 ? UInt32(text[0]) : 0, e.wireFlags, locked)
  }
  /// A modifier held on the host as long as here. Command and Option go
  /// down there only with the next key sent as a key: tapping Command twice
  /// for command mode never reaches the host (as the Windows key or Super
  /// it would open a menu), and Option and a letter that types é goes as é.
  private func holdModifier(_ e: NSEvent) {
    guard link.controlling, link.physicalKeys, let bit = Self.sides[e.keyCode] else { return }
    let down = e.modifierFlags.rawValue & bit != 0
    if [55, 54, 58, 61].contains(e.keyCode) {
      if down {
        link.waiting[e.keyCode] = false
        if [55, 54].contains(e.keyCode) && e.wireFlags == 1 {
          // A second press soon after: the double tap for the bar, not Start.
          link.loneDoubled = link.loneSend != nil
          link.loneSend?.cancel()
          link.loneSend = nil
          link.loneCommand = (e.keyCode, e.timestamp)
        } else {
          link.clearLone()
        }
      } else if let sent = link.waiting.removeValue(forKey: e.keyCode), sent {
        link.macKey(e.keyCode, down: false, modifiers: e.wireFlags)
      } else if let lone = link.loneCommand, lone.key == e.keyCode {
        link.loneCommand = nil
        let doubled = link.loneDoubled
        link.loneDoubled = false
        // Start on Windows (Super on Linux), as the key would there; a Mac
        // host has nothing for Command alone. Not in a game that has the
        // mouse: a stray press would take the player out of it.
        guard !doubled, e.timestamp - lone.at < 0.8, link.selected?.mac != true, !locked else { return }
        let key = e.keyCode
        let send = DispatchWorkItem { [link] in
          link.loneSend = nil
          // Command-Tab away and back, or a menu, doesn't count either.
          guard link.controlling, !link.controlsOpen, NSApp.isActive else { return }
          link.macKey(key, down: true, modifiers: 1, lone: true)
          link.macKey(key, down: false, modifiers: 0, lone: true)
        }
        link.loneSend = send
        DispatchQueue.main.asyncAfter(deadline: .now() + DoubleTap.window, execute: send)
      }
      return
    }
    link.clearLone()
    link.macKey(e.keyCode, down: down, modifiers: e.wireFlags)
  }
  override func keyUp(with e: NSEvent) {
    guard fullKeys?.duplicate(e) != true, link.physicalKeys else { return }
    link.macKey(e.keyCode, down: false, modifiers: e.wireFlags)
  }
  override func flagsChanged(with e: NSEvent) {
    fullKeys?.modifiers(e.modifierFlags)
    holdModifier(e)
    if !e.modifierFlags.contains(.command) { link.commandIsAlt = false }
    let flags = e.modifierFlags.intersection(.deviceIndependentFlagsMask)
    // Command is the Mac's Control: two quick taps open command mode.
    if e.keyCode == 55 || e.keyCode == 54 {
      if flags.subtracting(.capsLock) == (flags.contains(.command) ? .command : []) {
        if link.controlTap.control(pressed: flags.contains(.command), at: e.timestamp) {
          link.toggleControls.send()
        }
      } else {
        link.controlTap.other()
      }
    } else {
      link.controlTap.other()
    }
    super.flagsChanged(with: e)
  }
  /// Command and Option held here go down there too, now that something comes with them.
  private func sendWaiting(_ keys: Set<UInt16>, _ modifiers: UInt16) {
    for (key, sent) in link.waiting where !sent && keys.contains(key) {
      link.macKey(key, down: true, modifiers: modifiers)
      link.waiting[key] = true
    }
  }
  override func keyDown(with e: NSEvent) {
    if fullKeys?.duplicate(e) == true { return }
    link.controlTap.other()
    link.clearLone()
    if link.controlsOpen {
      // A command key acts here; any other closes the bar and still reaches
      // the computer, so no typing is lost.
      if e.isARepeat || controlsKey(e) { return }
      link.toggleControls.send()
    }
    if e.keyCode == 53, e.wireFlags == 0, link.dictation.escape(again: e.isARepeat) { return }
    // Escape goes to the computer, also with the mouse locked in a game (its
    // menu); Command twice frees the mouse, as on every viewer.
    // While the computer has the keyboard, ⌘Q, ⌘W, ⌘H, ⌘M and ⌘, are its
    // own, like every other shortcut; ⌘ twice then the shortcut acts on
    // Laminar. Without a session they stay with the viewer.
    if e.localWindowShortcut && !link.controlling {
      if e.keyCode == 3, !e.isARepeat {
        window?.turnFullScreen()
      }
      return
    }
    guard link.controlling else { return }
    // The repeat of a key that Command joined or left while it was down is no
    // new shortcut and no letter: V would paste again and again, or be typed.
    let commandTab = e.keyCode == 48 && e.wireFlags & 7 == 1
    if link.turnsCommand {
      let command = e.modifierFlags.contains(.command)
      if !e.isARepeat { begun[e.keyCode] = command } else if begun[e.keyCode] ?? command != command { return }
      link.turnCommand(alt: commandTab, modifiers: e.wireFlags)
    }
    if commandTab, fullKeys != nil, !UserDefaults.standard.bool(forKey: "hint.commandTab") {
      let name = link.hostName
      link.dictation.notice.send(T("⌘Tab goes to \(name). Press ⌘ twice first to switch apps on this Mac."))
      UserDefaults.standard.set(true, forKey: "hint.commandTab")
    }
    if link.physicalKeys && (asKey(e) || link.heldHere[e.keyCode] != nil) {
      // Held there for as long as here: games look at which keys are down.
      sendWaiting([54, 55, 58, 61], e.wireFlags)
      link.macKey(e.keyCode, down: true, modifiers: e.wireFlags)
      // Only the keys we watch have a reliable key-up under Command.
      if e.modifierFlags.contains(.command), fullKeys?.sending !== e { link.macKey(e.keyCode, down: false, modifiers: e.wireFlags) }
      return
    }
    if link.physicalKeys {
      // Text no key there makes: typed, with nothing held for it.
      for c in (e.characters ?? "").utf16 { action(4, key: c == 127 ? 8 : c) }
      return
    }
    switch e.keyCode {
    case 48, 53, 96...101, 103, 109, 111, 115...126:
      action(9, key: e.keyCode, modifiers: link.there(modifiers: e.wireFlags))
    default:
      let text = e.wireFlags & 7 == 0 ? e.characters : e.charactersIgnoringModifiers
      for c in (text ?? "").utf16 {
        action(4, key: c == 127 ? 8 : c, modifiers: link.there(modifiers: e.wireFlags))
      }
    }
  }
  /// Whether the mouse is locked, or will be again once the bar is closed.
  var locks: Bool { locked || (gameHolds && !freed) }
  func lockToggle() {
    let release = locks
    freed = gameHolds && release
    if release { cancelInput() } else { byGame = lock() && gameHolds }
  }
  // The bar's letters act on the viewer. Returns false for any other key.
  private func controlsKey(_ e: NSEvent) -> Bool {
    guard e.wireFlags & 7 == 0 else { return false }
    if link.menu.waiting {
      switch e.keyCode {
      case 48: link.menu.turn(e.wireFlags & 8 == 0 ? 1 : -1); return true
      case 124: link.menu.arrow(1, 0); return true
      case 125: link.menu.arrow(0, 1); return true
      case 123: link.menu.arrow(-1, 0); return true
      case 126: link.menu.arrow(0, -1); return true
      case 36, 76: link.menu.choose(); return true
      case 49 where link.menu.ring.lit >= 0: link.menu.choose(); return true
      default: break
      }
    }
    switch e.charactersIgnoringModifiers?.lowercased() {
    case "f":
      // The menu first: it closes by itself while the window changes, and would open again.
      link.toggleControls.send()
      window?.turnFullScreen()
      return true
    case "q":
      // Command mode is already deliberate: Q ends at once, like Windows.
      link.toggleControls.send()
      link.disconnect()
      return true
    case "r": lockToggle()
    case "m" where !link.remoteMac: link.setCommandCtrl(!link.commandCtrl)
    case "d" where link.dictation.ready: link.dictate()
    default:
      if e.keyCode != 53 { return false }
    }
    link.toggleControls.send()
    return true
  }
  override func performKeyEquivalent(with e: NSEvent) -> Bool {
    guard window?.firstResponder === self, e.type == .keyDown else { return super.performKeyEquivalent(with: e) }
    // In command mode a ⌘ shortcut is Laminar's own: ⌘Q quits it, ⌘W closes
    // its window, ⌘H hides it, through the menu.
    if link.controlsOpen && e.modifierFlags.contains(.command) {
      link.toggleControls.send()
      if e.keyCode == 13 { if window?.isFull == true { window?.close() } else { window?.performClose(nil) }; return true }
      if e.keyCode == 46 { window?.miniaturize(nil); return true }
      return super.performKeyEquivalent(with: e)
    }
    guard link.controlsOpen || (link.controlling && e.modifierFlags.contains(.command))
    else { return super.performKeyEquivalent(with: e) }
    keyDown(with: e)
    return true
  }
  @discardableResult private func move(_ e: NSEvent) -> Bool {
    guard link.controlling, window?.isKeyWindow == true else { return false }
    if locked {
      action(1, CGPoint(x: e.deltaX, y: e.deltaY), modifiers: e.wireFlags)
      return true
    }
    return position(convert(e.locationInWindow, from: nil))
  }
  override func mouseMoved(with e: NSEvent) { move(e); showCursor() }
  override func mouseDragged(with e: NSEvent) {
    move(e)
    dragged = e
    let outside = !locked && buttons == [0] && !bounds.contains(convert(e.locationInWindow, from: nil))
    if outside && !askedDrag && link.beside == nil { link.dragOut() }
    askedDrag = outside
  }
  /// The host ended its drag of these files. Go on with one of this Mac's own.
  func drag(_ files: DraggedOut) {
    guard buttons == [0], !locked, let e = dragged, window != nil else { return }
    #if UI_TEST
    if let takes = Self.takes { return takes(files) }
    #endif
    press(0, down: false)
    let at = convert(e.locationInWindow, from: nil)
    let items = files.names.indices.map { i in
      let item = NSDraggingItem(pasteboardWriter: files.promise(i))
      let icon = NSWorkspace.shared.icon(for: files.type(i))
      let step = CGFloat(min(i, 5) * 4)
      item.setDraggingFrame(CGRect(x: at.x - 16 + step, y: at.y - 16 + step, width: 32, height: 32), contents: icon)
      return item
    }
    beginDraggingSession(with: items, event: e, source: self)
  }
  override func rightMouseDragged(with e: NSEvent) { move(e) }
  override func otherMouseDragged(with e: NSEvent) { move(e) }
  override func mouseDown(with e: NSEvent) {
    link.clearLone()
    // A click or scroll between two Command taps is no command mode: Command
    // held while clicking or scrolling stays here.
    link.controlTap.other()
    window?.makeFirstResponder(self)
    guard e.buttonNumber < 5, link.controlling, window?.isKeyWindow == true else { return }
    if link.gameHz > 0 || freed, !locked, lock() {
      // Taken again for the game that has it, so it comes back with the game's menu.
      byGame = gameHolds
      freed = false
      return
    }
    guard locked || move(e) else { return }
    // Command and a click is Ctrl and a click there. In a game only keys count.
    if link.turnsCommand, link.physicalKeys, !locked {
      link.turnCommand(alt: false, modifiers: e.wireFlags)
      sendWaiting([54, 55], e.wireFlags)
    }
    press(UInt16(e.buttonNumber), modifiers: e.wireFlags)
  }
  override func mouseUp(with e: NSEvent) {
    press(UInt16(e.buttonNumber), down: false, modifiers: e.wireFlags)
  }
  override func rightMouseDown(with e: NSEvent) { mouseDown(with: e) }
  override func rightMouseUp(with e: NSEvent) { mouseUp(with: e) }
  override func otherMouseDown(with e: NSEvent) { mouseDown(with: e) }
  override func otherMouseUp(with e: NSEvent) { mouseUp(with: e) }
  // Files dropped on the picture are pasted there, after a click where they fell.
  override func draggingEntered(_ d: NSDraggingInfo) -> NSDragOperation { draggingUpdated(d) }
  override func draggingUpdated(_ d: NSDraggingInfo) -> NSDragOperation {
    link.beside == nil && link.controlling && !locked && buttons.isEmpty && d.draggingSource as? Surface !== self && position(convert(d.draggingLocation, from: nil)) ? .copy : []
  }
  override func performDragOperation(_ d: NSDraggingInfo) -> Bool {
    let only: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
    let files = d.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: only) as? [URL] ?? []
    guard !files.isEmpty, draggingUpdated(d) == .copy else { return false }
    window?.makeKeyAndOrderFront(nil)
    link.primary.sessions?.focus(link, window: window)
    press(0)
    press(0, down: false)
    link.drop(files)
    return true
  }
  override func scrollWheel(with e: NSEvent) {
    link.clearLone()
    link.controlTap.other()
    guard locked || move(e) else { return }
    let factor: CGFloat = e.hasPreciseScrollingDeltas ? 1 : 12
    let d = CGPoint(x: e.scrollingDeltaX * factor, y: e.scrollingDeltaY * factor)
    let m = e.momentumPhase.isEmpty ? 0 : e.momentumPhase == .began ? 1 : e.momentumPhase == .changed ? 2 : 3
    let phase = e.phase == .began ? 1 : e.phase == .ended || e.phase == .cancelled ? 4 : 2
    action(3, d, m == 0 ? Int32(phase) : 0, Int32(m), modifiers: e.wireFlags)
  }
}

extension Surface: NSDraggingSource {
  func draggingSession(_ s: NSDraggingSession, sourceOperationMaskFor c: NSDraggingContext) -> NSDragOperation { .copy }
  func ignoreModifierKeys(for s: NSDraggingSession) -> Bool { true }
  #if UI_TEST
  func draggingSession(_: NSDraggingSession, willBeginAt p: NSPoint) { Self.says("its drag begins at \(p)") }
  func draggingSession(_: NSDraggingSession, movedTo p: NSPoint) { Self.says("its drag is at \(p)") }
  func draggingSession(_: NSDraggingSession, endedAt p: NSPoint, operation o: NSDragOperation) {
    Self.says("its drag ended at \(p), \(o.isEmpty ? "nothing dropped" : "dropped")")
  }
  #endif
}

/// Files that are dragged from the host to a program on this Mac. They are fetched
/// all together when the first is dropped somewhere.
final class DraggedOut: NSObject, NSFilePromiseProviderDelegate, @unchecked Sendable {
  private(set) var names: [(name: String, folder: Bool)] = []
  private var raw: OpaquePointer?
  private let lock = NSLock()  // Below, and one fetch at a time.
  private var here: Result<URL, Error>?
  private let queue = OperationQueue()

  /// What the host answered, or nil while it hasn't.
  init?(_ session: OpaquePointer) {
    super.init()
    raw = live_dragged(session, Unmanaged.passUnretained(self).toOpaque()) { me, name, folder in
      Unmanaged<DraggedOut>.fromOpaque(me!).takeUnretainedValue().names.append((String(cString: name!), folder))
    }
    if raw == nil { return nil }
  }
  deinit {
    live_drag_free(raw)
    if case .success(let folder) = here { try? FileManager.default.removeItem(at: folder) }
  }
  func type(_ i: Int) -> UTType {
    names[i].folder ? .folder : UTType(filenameExtension: (names[i].name as NSString).pathExtension) ?? .data
  }
  func promise(_ i: Int) -> NSFilePromiseProvider {
    let p = NSFilePromiseProvider(fileType: type(i).identifier, delegate: self)
    p.userInfo = (self, i)  // The delegate alone would not keep it.
    return p
  }
  private func index(_ p: NSFilePromiseProvider) -> Int { (p.userInfo as! (DraggedOut, Int)).1 }
  func operationQueue(for p: NSFilePromiseProvider) -> OperationQueue { queue }
  func filePromiseProvider(_ p: NSFilePromiseProvider, fileNameForType: String) -> String { names[index(p)].name }
  func filePromiseProvider(_ p: NSFilePromiseProvider, writePromiseTo url: URL, completionHandler done: @escaping (Error?) -> Void) {
    do {
      // Beside where they go, so that they appear there whole.
      let folder = try lock.withLock {
        if here == nil {
          here = Result {
            let disk = FileManager.default
            let folder = try disk.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: url, create: true)
            guard live_drag_save(raw!, folder.path) == names.count else {
              try? disk.removeItem(at: folder)
              throw CocoaError(.fileWriteUnknown)
            }
            return folder
          }
        }
        return try here!.get()
      }
      try FileManager.default.moveItem(at: folder.appendingPathComponent(names[index(p)].name), to: url)
      done(nil)
    } catch { done(error) }
  }
}

private struct Display: NSViewRepresentable {
  let link: Link
  func makeNSView(context: Context) -> Surface {
    let view = Surface(link)
    view.registerForDraggedTypes([.fileURL])
    return view
  }
  func updateNSView(_ view: Surface, context: Context) {}
}

struct SessionView: View {
  @ObservedObject var link: Link
  @Environment(\.displayScale) private var density
  @Environment(\.dismissWindow) private var dismiss
  @Environment(\.appearsActive) private var active
  var body: some View {
    GeometryReader { geo in
      ZStack {
        Display(link: link).id(link.revision)
          .onChange(of: geo.size, initial: true) { link.resize(geo.size, density) }
          .onChange(of: density) { link.resize(geo.size, density) }
        ViewerControls(link: link, menu: link.menu, keyboard: .constant(false), screen: geo.frame(in: .local))
        LockedOverlay(link: link, locked: link.lockedScreens)
      }
    }
    .ignoresSafeArea(edges: link.strip > 0 ? .all : [])
    .frame(minWidth: 680, minHeight: 400).background(.black).preferredColorScheme(.dark)
    .navigationTitle(link.monitorName.map { "\(link.hostName), \($0)" } ?? link.hostName)
    .navigationSubtitle(link.linkState == .streaming && link.stats.rtt > 0
      ? "\(link.linkState.name) · " + T("\(Int(link.stats.rtt.rounded())) ms") : link.linkState.name)
    .onChange(of: active) {
      // Another window or app in front: nothing stays held on the host.
      if !active { link.surface?.cancelInput() }
    }
    .onChange(of: active, initial: true) { link.dictation.seen = active }
    .onReceive(NotificationCenter.default.publisher(for: NSApplication.didHideNotification)) { _ in link.lockedScreens.stopDesk() }
    .onReceive(NotificationCenter.default.publisher(for: NSWindow.didMiniaturizeNotification)) { note in
      if note.object as? NSWindow === link.surface?.window { link.lockedScreens.stopDesk() }
    }
    .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.screensDidSleepNotification)) { _ in
      link.lockedScreens.stopDesk()
    }
    .onReceive(link.lockedScreens.$open.dropFirst()) { _ in DispatchQueue.main.async { FullPanel.bars() } }
    .onChange(of: link.active, initial: true) {
      guard !link.active else { return }
      let window = link.surface?.window
      if link.beside == nil { dismiss(id: "stream", value: link.streamID) }
      // dismissWindow can miss while a sheet is closing; close it directly too.
      DispatchQueue.main.async {
        if !link.active, let window, FullPanel.link(window) === link { window.close() }
      }
    }
    .background { if link.beside == nil { WindowMemory(link: link) } }
  }
}

/// One more monitor of the computer that `first` streams from, in a window of its own.
struct BesideView: View {
  let first: Link
  let monitor: Computer.Monitor
  @StateObject private var link = Link()
  @State private var shown = false
  @Environment(\.displayScale) private var density
  @Environment(\.dismissWindow) private var dismissWindow
  var body: some View {
    Group {
      if link.active { SessionView(link: link) } else {
        // The computer starts a second host for it, which takes a few seconds.
        Text(link.status).foregroundStyle(Color.mist).padding(40)
          .frame(maxWidth: .infinity, maxHeight: .infinity).background(.black)
      }
    }
    .navigationTitle("\(first.hostName), \(monitor.name)")
    .onAppear {
      guard first.active else { return close() }
      if link.active || link.desired { return }  // Only the window's frame changed: FullPanel.
      first.shownBeside.insert(monitor.id)
      link.start(monitor, beside: first, CGSize(width: 1280, height: 800), density)
    }
    .onDisappear {
      if FullPanel.restyling(link) || link.changingKind { return }
      first.shownBeside.remove(monitor.id)
      link.disconnect()
    }
    .onReceive(first.$active) { if !$0 { close() } }
    // It was turned off there, or the first session ended.
    .onChange(of: link.endedWhy) { if link.endedWhy != 0 { close() } }
    .onChange(of: link.active) { if link.active { shown = true } else if shown { close() } }
  }
  private func close() {
    link.disconnect()
    dismissWindow(id: "beside", value: BesideWindow(computer: first.streamID, monitor: monitor))
  }
}

extension NSWindow {
  /// Over the whole display (FullPanel), or in macOS's own full screen.
  var isFull: Bool { styleMask.contains(.fullScreen) || FullPanel.has(self) }
  /// In and out of full screen. The green button and macOS's menu come through FullPanel.take.
  func turnFullScreen(automatic: Bool = false) {
    if !automatic { FullPanel.command = self }
    defer { FullPanel.command = nil }
    collectionBehavior.insert(.fullScreenPrimary)
    toggleFullScreen(nil)
  }
}

/// A stream fills the whole display on its desktop by default. In a separate
/// Space macOS fits it below the camera and leaves the strip beside it black.
@MainActor final class FullPanel {
  // Native Spaces announce the turn synchronously but finish it later.
  static weak var command: NSWindow?
  /// The window went over the whole display, or came back.
  static let turned = Notification.Name("laminar.fullPanel")
  /// macOS takes the content out of the window for a moment then. To SwiftUI it
  /// disappears, which otherwise ends the session.
  private static let restyling = NSHashTable<Link>.weakObjects()
  static func restyling(_ link: Link) -> Bool { restyling.contains(link) }
  private static var all: [ObjectIdentifier: FullPanel] = [:]
  private static let links = NSMapTable<NSWindow, Link>.weakToWeakObjects()
  private static let changing = NSHashTable<NSWindow>.weakObjects()
  private static var known: Set<ObjectIdentifier> = []
  private static var watching = false

  private weak var window: NSWindow?
  /// The display it lies over.
  private var covered = NSRect.zero
  private let before: (style: NSWindow.StyleMask, frame: NSRect, shadow: Bool, colour: NSColor?)

  static func link(_ window: NSWindow?) -> Link? { window.flatMap { links.object(forKey: $0) } }
  static func has(_ window: NSWindow?) -> Bool { window.map { all[ObjectIdentifier($0)]?.window === $0 } ?? false }
  /// The points beside the camera, 0 on a display without one.
  static func strip(_ screen: NSScreen?) -> CGFloat {
    #if FULL_SCREEN_TEST
    if let made = Trial.strip { return made }
    #endif
    return screen?.safeAreaInsets.top ?? 0
  }

  /// A window with a stream. Whoever asks it for full screen, as the green
  /// button does, gets this one.
  static func take(_ window: NSWindow, _ link: Link?) {
    links.setObject(link, forKey: window)
    if window.isKeyWindow, let link, link.active {
      link.primary.sessions?.focus(link, window: window)
      link.pauseControllers(false)
    }
    if let link {
      let top = has(window) ? strip(window.screen) : 0
      if link.strip != top { link.strip = top }
    }
    if !watching { watching = true; watch() }
    let kind: AnyClass = window.classForCoder  // not the one that observing it puts before its own
    guard known.insert(ObjectIdentifier(kind)).inserted else { return }
    let toggle = #selector(NSWindow.toggleFullScreen(_:))
    if let m = class_getInstanceMethod(kind, toggle) {
      typealias Way = @convention(c) (NSWindow, Selector, Any?) -> Void
      let own = unsafeBitCast(method_getImplementation(m), to: Way.self)
      let new: @convention(block) (NSWindow, Any?) -> Void = { w, sender in
        MainActor.assumeIsolated { if !turn(w) { own(w, toggle, sender) } }
      }
      class_replaceMethod(kind, toggle, imp_implementationWithBlock(new), method_getTypeEncoding(m))
    }
    // A window without a frame takes no keys unless it says so, and stays below the menu bar.
    for name in [#selector(getter: NSWindow.canBecomeKey), #selector(getter: NSWindow.canBecomeMain)] {
      guard let m = class_getInstanceMethod(kind, name) else { continue }
      typealias Way = @convention(c) (NSWindow, Selector) -> Bool
      let own = unsafeBitCast(method_getImplementation(m), to: Way.self)
      let new: @convention(block) (NSWindow) -> Bool = { w in MainActor.assumeIsolated { has(w) || own(w, name) } }
      class_replaceMethod(kind, name, imp_implementationWithBlock(new), method_getTypeEncoding(m))
    }
    let constrain = #selector(NSWindow.constrainFrameRect(_:to:))
    if let m = class_getInstanceMethod(kind, constrain) {
      typealias Way = @convention(c) (NSWindow, Selector, NSRect, NSScreen?) -> NSRect
      let own = unsafeBitCast(method_getImplementation(m), to: Way.self)
      let new: @convention(block) (NSWindow, NSRect, NSScreen?) -> NSRect = { w, r, s in
        MainActor.assumeIsolated { has(w) ? r : own(w, constrain, r, s) }
      }
      class_replaceMethod(kind, constrain, imp_implementationWithBlock(new), method_getTypeEncoding(m))
    }
  }

  /// Leave the kind we're in. Only on the way in does the setting count.
  private static func turn(_ window: NSWindow) -> Bool {
    if changing.contains(window) { return false }
    if let panel = all[ObjectIdentifier(window)], panel.window === window { panel.leave(); return true }
    guard !window.styleMask.contains(.fullScreen), links.object(forKey: window)?.fullScreenStyle == .borderless,
      let screen = window.screen else { return false }
    let panel = FullPanel(window)
    all[ObjectIdentifier(window)] = panel
    panel.cover(screen)
    return true
  }

  static func choose(for primary: Link) {
    for case let window as NSWindow in links.keyEnumerator().allObjects {
      guard let link = links.object(forKey: window), link.primary === primary else { continue }
      link.objectWillChange.send()
      // Let AppKit finish telling us if a turn has already begun.
      DispatchQueue.main.async { choose(window) }
    }
  }

  /// Go through a window without saving it. Read the choice again after
  /// each turn, since it can change while the Space is sliding.
  private static func choose(_ window: NSWindow, attempts: Int = 0) {
    guard !changing.contains(window), window.isVisible, let link = links.object(forKey: window), link.active else { return }
    if window.isFull {
      if window.styleMask.contains(.fullScreen) == (link.fullScreenStyle == .macOS) {
        if link.changingKind {
          window.layoutIfNeeded()
          link.changingKind = false
        }
        return
      }
      link.changingKind = true
    }
    guard link.changingKind else { return }
    let wasFull = window.isFull
    window.turnFullScreen(automatic: true)
    // AppKit can ignore a turn just after another Space went away.
    if !changing.contains(window), window.isFull == wasFull {
      guard attempts < 20 else { link.changingKind = false; return }
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
        if link.changingKind { choose(window, attempts: attempts + 1) }
      }
    }
  }

  private static func finished(_ window: NSWindow) {
    changing.remove(window)
    if let link = links.object(forKey: window) {
      titleBar(window, hidden: window.styleMask.contains(.fullScreen))
      link.strip = 0
    }
    DispatchQueue.main.async { bars(); choose(window) }
  }

  private static func titleBar(_ window: NSWindow, hidden: Bool) {
    window.titleVisibility = hidden ? .hidden : .visible
    window.titlebarAppearsTransparent = hidden
    window.titlebarSeparatorStyle = hidden ? .none : .automatic
    for button in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
      window.standardWindowButton(button)?.isHidden = hidden
    }
  }

  private init(_ window: NSWindow) {
    self.window = window
    before = (window.styleMask, window.frame, window.hasShadow, window.backgroundColor)
  }
  private func cover(_ screen: NSScreen) {
    guard let window else { return }
    covered = screen.frame
    restyle(window, .borderless, covered)
    window.hasShadow = false
    window.backgroundColor = .black
    tell(window)
  }
  private func leave() {
    guard let window else { return }
    Self.all[ObjectIdentifier(window)] = nil
    let frame = window.screen.map { WindowPlaces.onScreen(before.frame, $0.frame, $0.visibleFrame) } ?? before.frame
    restyle(window, before.style, frame)
    window.hasShadow = before.shadow
    window.backgroundColor = before.colour
    tell(window)
  }
  /// A new style takes the keys away from the picture, and can move the window.
  private func restyle(_ window: NSWindow, _ style: NSWindow.StyleMask, _ frame: NSRect) {
    let (keys, first) = (window.isKeyWindow, window.firstResponder)
    if let link = Self.link(window) {
      Self.restyling.add(link)
      DispatchQueue.main.async { Self.restyling.remove(link) }
    }
    window.styleMask = style
    window.isExcludedFromWindowsMenu = false
    window.collectionBehavior.remove(.ignoresCycle)
    window.collectionBehavior.insert(.participatesInCycle)
    window.setFrame(frame, display: true)
    if keys { window.makeKey() }
    if let first, first !== window { window.makeFirstResponder(first) }
  }
  private func tell(_ window: NSWindow, turned: Bool = true) {
    let link = Self.links.object(forKey: window)
    link?.strip = Self.has(window) ? Self.strip(window.screen) : 0
    Self.bars()
    if turned { NotificationCenter.default.post(name: Self.turned, object: window) }
    if link?.changingKind == true { DispatchQueue.main.async { Self.choose(window) } }
  }

  static var keys: FullScreenKeys?
  /// The bars stay away even with the menu or a dialog open. Command-Tab
  /// goes to the computer only while the picture takes the keys.
  static func bars(resigning: Surface? = nil) {
    // Even during a Space transition the previous window must stop polling.
    if let keys, keys.surface?.window !== NSApp.keyWindow {
      keys.stop()
      Self.keys = nil
    }
    // AppKit sets the presentation options itself between will and did.
    guard changing.anyObject == nil else { return }
    let key = NSApp.keyWindow
    // Back on its Space, macOS puts its own options in a moment later, over whatever was set before.
    if let key, key.styleMask.contains(.fullScreen), !NSApp.presentationOptions.contains(.fullScreen) { return }
    let hidden: NSApplication.PresentationOptions = [.hideDock, .hideMenuBar], waiting: NSApplication.PresentationOptions = [.autoHideDock, .autoHideMenuBar]
    let full = links.keyEnumerator().contains {
      guard let w = $0 as? NSWindow else { return false }
      return w.isFull && w.isVisible && w.isOnActiveSpace && (key == nil || key?.screen == w.screen)
    }
    guard full || ours else { return }
    ours = full
    var picture: Surface?
    if full, NSApp.isActive, let key, key.isFull, key.isOnActiveSpace, key.isKeyWindow, key.attachedSheet == nil,
      let s = key.firstResponder as? Surface, s !== resigning, let link = links.object(forKey: key),
      s.link === link, link.active, link.controlling, !link.controlsOpen, !link.lockedScreens.open,
      link.reconnecting == nil, !link.lost {
      picture = s
    }
    if picture == nil || keys?.surface !== picture {
      keys?.stop()
      keys = picture.map(FullScreenKeys.init)
    }
    var now = NSApp.presentationOptions
    let had = now
    now.subtract(hidden.union(waiting).union(.disableProcessSwitching))
    // autoHideToolbar requires both fullScreen and autoHideMenuBar.
    if full {
      now.remove(.autoHideToolbar)
      now.formUnion(hidden)
    } else if now.contains(.fullScreen) {
      now.formUnion(waiting)
    } else if !now.isDisjoint(with: [.disableForceQuit, .disableSessionTermination, .disableMenuBarTransparency]) {
      now.insert(.autoHideDock)
    }
    if picture != nil { now.insert(.disableProcessSwitching) }
    if now != had { NSApp.presentationOptions = now }
  }
  private static var ours = false
  private static var options: NSKeyValueObservation?

  private static func watch() {
    func on(_ name: Notification.Name, _ act: @escaping @MainActor (NSWindow?) -> Void) {
      NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { n in
        nonisolated(unsafe) let window = n.object as? NSWindow
        MainActor.assumeIsolated { act(window) }
      }
    }
    on(NSWindow.willEnterFullScreenNotification) { w in
      guard let w else { return }
      changing.add(w)
      // With another app in front macOS brings ours as this window slides in: to it, not to the list used before.
      if links.object(forKey: w) != nil { LastWindow.used = w }
    }
    on(NSWindow.willExitFullScreenNotification) { if let w = $0 { changing.add(w) } }
    on(NSWindow.didEnterFullScreenNotification) { if let w = $0 { finished(w) } }
    on(NSWindow.didExitFullScreenNotification) { if let w = $0 { finished(w) } }
    on(NSWindow.didBecomeKeyNotification) { w in
      if let link = link(w) {
        link.pauseControllers(false)
        link.primary.sessions?.focus(link, window: w)
        link.primary.sessions?.objectWillChange.send()
      }
      bars()
    }
    on(NSWindow.didResignKeyNotification) { w in
      link(w)?.pauseControllers(true)
      let sessions = link(w)?.primary.sessions
      DispatchQueue.main.async { sessions?.objectWillChange.send(); bars() }
    }
    on(NSWindow.willBeginSheetNotification) { _ in DispatchQueue.main.async { bars() } }
    on(NSWindow.didEndSheetNotification) { _ in DispatchQueue.main.async { bars() } }
    // SwiftUI opens the same window for the next session, so it gets its frame back.
    on(NSWindow.willCloseNotification) { w in
      guard let w else { return }
      if let link = links.object(forKey: w) {
        link.changingKind = false
        if link.active && link.surface?.window === w { link.disconnect() }
        links.removeObject(forKey: w)
        if !changing.contains(w), w.styleMask.contains(.fullScreen) { titleBar(w, hidden: false) }
      }
      changing.remove(w)
      guard let panel = all[ObjectIdentifier(w)], panel.window === w else { return }
      DispatchQueue.main.async { panel.leave() }
    }
    options = NSApp.observe(\.currentSystemPresentationOptions) { _, _ in DispatchQueue.main.async { bars() } }
    on(NSApplication.didBecomeActiveNotification) { _ in bars() }
    on(NSApplication.didResignActiveNotification) { _ in bars() }
    NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.activeSpaceDidChangeNotification, object: nil, queue: .main) { _ in
      MainActor.assumeIsolated { bars() }
    }
    // As the Dock and the menu bar go away, macOS moves the window back to its
    // old corner. Here nothing of that is drawn yet.
    on(NSWindow.didMoveNotification) { w in
      if let w, let panel = all[ObjectIdentifier(w)], panel.window === w, w.screen?.frame == panel.covered, w.frame != panel.covered {
        w.setFrame(panel.covered, display: true)
      }
    }
    on(NSWindow.didChangeScreenNotification) { _ in settle() }
    on(NSApplication.didChangeScreenParametersNotification) { _ in settle() }
  }
  private static var settling: DispatchWorkItem?
  /// A display was plugged in or out, or has another size. That comes in a burst.
  private static func settle() {
    settling?.cancel()
    let work = DispatchWorkItem { MainActor.assumeIsolated { follow() } }
    settling = work
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.4, execute: work)
  }
  private static func follow() {
    for (_, panel) in all {
      guard let window = panel.window, let screen = window.screen ?? NSScreen.main else { continue }
      panel.covered = screen.frame
      if window.frame != screen.frame { window.setFrame(screen.frame, display: true) }
      panel.tell(window, turned: false)
    }
  }
}

/// Command-Tab and a click in the Dock bring an app's windows on the Space in
/// front. So beside another app the computer list came, not the stream in full
/// screen that was used last.
@MainActor enum LastWindow {
  fileprivate(set) static weak var used: NSWindow?
  static func watch() {
    on(NSApplication.willResignActiveNotification) { _ in used = NSApp.mainWindow }
    on(NSApplication.didBecomeActiveNotification) { _ in
      // Without a main window yet, a person chose one: by a click on it, or in the Dock's menu.
      if let used, NSApp.mainWindow != nil, used.isVisible, !used.isOnActiveSpace { used.makeKeyAndOrderFront(nil) }
      used = nil
    }
    // SwiftUI leaves a Window scene's window out of the list in the Window menu and the Dock's.
    on(NSWindow.didBecomeMainNotification) { if let w = $0 as? NSWindow, !(w is NSPanel) { w.isExcludedFromWindowsMenu = false } }
  }
  private static func on(_ name: Notification.Name, _ act: @escaping @MainActor (Any?) -> Void) {
    NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { n in
      nonisolated(unsafe) let object = n.object
      MainActor.assumeIsolated { act(object) }
    }
  }
}

/// A frame from before arrangements were saved may belong to a missing display.
/// Keep it without an arrangement until we can match it, even after a move.
struct WindowPlaces {
  typealias Place = Computer.WindowPlace
  typealias Screen = Computer.WindowScreen
  @MainActor static var screens: [Screen] {
    NSScreen.screens.map { Screen(name: $0.localizedName, bounds: $0.frame) }.sorted {
      ($0.name, $0.bounds.minX, $0.bounds.minY) < ($1.name, $1.bounds.minX, $1.bounds.minY)
    }
  }
  // A full panel can move to a smaller screen. Its normal frame identifies
  // the display at the next launch, even when part of it overlaps a neighbour.
  static func onScreen(_ frame: CGRect, _ screen: CGRect, _ room: CGRect) -> CGRect {
    if screen.contains(CGPoint(x: frame.midX, y: frame.midY)) { return frame }
    let w = min(frame.width, room.width), h = min(frame.height, room.height)
    return CGRect(x: room.midX - w / 2, y: room.midY - h / 2, width: w, height: h)
  }
  private(set) var entries: [Place]
  private(set) var arrangement: [Screen]
  private(set) var until: TimeInterval?
  var exitPlace: Place?
  init(_ computer: Computer, _ screens: [Screen]) {
    arrangement = screens
    entries = computer.windowPlaces ?? []
    if entries.isEmpty, computer.frame != nil || computer.fullScreen == true {
      var old = Place(screens: [], frame: computer.frame, full: computer.fullScreen == true)
      if old.frame == nil || Self.fits(old, screens) { old.screens = screens }
      entries.append(old)
    }
  }
  private static func fits(_ place: Place, _ screens: [Screen]) -> Bool {
    guard let frame = place.frame else { return false }
    let r = NSRectFromString(frame)
    return screens.contains { $0.bounds.contains(NSPoint(x: r.midX, y: r.midY)) }
  }
  var target: Place? {
    entries.last { $0.screens == arrangement || ($0.screens.isEmpty && Self.fits($0, arrangement)) }
  }
  mutating func changed(_ screens: [Screen], now: TimeInterval) {
    guard screens != arrangement else { return }
    arrangement = screens
    exitPlace = nil
    until = now + 4  // The host can put its windows back as late as three seconds afterwards.
  }
  // A native Space may finish leaving after the return timer has fired.
  mutating func beginExit() {
    if until != nil { exitPlace = target }
  }
  mutating func settled(now: TimeInterval) -> Place? {
    guard let until, now >= until else { return nil }
    self.until = nil
    return target
  }
  mutating func save(_ place: Place, personal: Bool = false) -> Bool {
    guard until == nil || personal, place.screens == arrangement, place != target else { return false }
    let screens = arrangement
    entries.removeAll { $0.screens == screens || ($0.screens.isEmpty && Self.fits($0, screens)) }
    entries.append(place)
    entries = Array(entries.suffix(8))
    return true
  }
}

extension Computer.WindowPlace {
  func matches(_ actual: CGRect, screen: CGRect?, full: Bool, zoomed: Bool) -> Bool {
    guard self.full == full, full || self.zoomed == zoomed else { return false }
    guard let frame else { return true }
    let r = NSRectFromString(frame)
    if !full && !zoomed { return actual == r }
    // A zoomed or full window stores its normal frame, which identifies the display.
    return screen?.contains(NSPoint(x: r.midX, y: r.midY)) == true
  }
}

extension Computer {
  @MainActor var opening: WindowPlace {
    let memory = WindowPlaces(self, WindowPlaces.screens)
    return memory.target ?? WindowPlace(screens: memory.arrangement, frame: frame, full: fullScreen == true)
  }
}

/// The stream window comes back as it was last left for this computer: full
/// screen, or the same size and place. Every setting is the last one used.
/// FullScreenTests.swift goes through the ways in and out of it.
private struct WindowMemory: NSViewRepresentable {
  let link: Link
  func makeNSView(context: Context) -> Watcher { Watcher(link: link) }
  func updateNSView(_ view: Watcher, context: Context) {}
  final class Watcher: NSView {
    let link: Link
    private var watching: [NSObjectProtocol] = []
    private var sessions: AnyCancellable?
    /// The window isn't as it was left yet, so how it is now is nobody's choice.
    private var restoring = false
    private var places: WindowPlaces?
    private var normal: String?
    private var zoomed = false
    private var returnWork: DispatchWorkItem?
    /// Counts the sessions: what was still waiting for an earlier one stops.
    private var session = 0
    /// Between will and did: macOS ignores toggleFullScreen, and the frame is on its way.
    /// No did comes when macOS gives up, as while the last session's Space still goes.
    private var began: Date?
    private var personalTurn = false
    private var personalResize = false
    private var changing: Bool { began.map { Date().timeIntervalSince($0) < 1.5 } ?? false }
    /// The window closes, which also ends full screen. Nobody chose that.
    private var closing = false
    init(link: Link) {
      self.link = link
      super.init(frame: .zero)
      // SwiftUI keeps this view and its window from one session to the next, so
      // being put into a window happens only once: the second session since the
      // app started came as a window. Each one counts.
      sessions = link.$active.removeDuplicates().sink { [weak self] active in
        DispatchQueue.main.async { if active { self?.restore() } }
      }
    }
    required init?(coder: NSCoder) { nil }
    deinit { watching.forEach(NotificationCenter.default.removeObserver) }
    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      if FullPanel.restyling(link) { return }  // Out and into the same window at once.
      watching.forEach(NotificationCenter.default.removeObserver)
      watching = []
      began = nil
      guard let window else { return }
      on(NSWindow.willCloseNotification, window) { $0.closing = true; $0.returnWork?.cancel() }
      on(NSApplication.didChangeScreenParametersNotification, NSApp) { $0.screensChanged() }
      for name in [NSWindow.willEnterFullScreenNotification, NSWindow.willExitFullScreenNotification] {
        on(name, window) { w in
          w.began = Date()
          w.personalTurn = FullPanel.command === w.window
          if name == NSWindow.willExitFullScreenNotification && w.personalTurn { w.beginExit() }
        }
      }
      on(NSWindow.didEnterFullScreenNotification, window) { w in
        w.began = nil
        // The last session's Space, on its way out, gives the keyboard to the list.
        if w.restoring, NSApp.isActive, let list = NSApp.keyWindow, list.attachedSheet == nil,
           list.identifier?.rawValue.hasPrefix("viewer") == true { w.window?.makeKey() }
        w.remember(turn: true, personal: w.personalTurn)
        w.restoring = false
      }
      on(NSWindow.didExitFullScreenNotification, window) { $0.began = nil; $0.remember(turn: true, personal: $0.personalTurn) }
      on(FullPanel.turned, window) { w in
        let personal = FullPanel.command === w.window
        if personal && w.window?.isFull == false { w.beginExit() }
        w.remember(turn: true, personal: personal)
        if w.window?.isFull == true { w.restoring = false }
      }
      // AppKit also sends didEndLiveResize while it fits a smaller screen.
      on(NSWindow.willStartLiveResizeNotification, window) { $0.personalResize = NSEvent.pressedMouseButtons & 1 != 0 }
      on(NSWindow.didEndLiveResizeNotification, window) { w in
        w.remember(personal: w.personalResize)
        w.personalResize = false
      }
      on(NSWindow.didResizeNotification, window) { w in
        if let window = w.window, !window.inLiveResize, window.isZoomed != w.zoomed { w.remember() }
      }
      on(NSWindow.didChangeScreenNotification, window) { w in
        if FullPanel.has(w.window) { w.remember(turn: true) }
      }
      on(NSWindow.didMoveNotification, window) { $0.remember(personal: NSEvent.pressedMouseButtons & 1 != 0) }
      restore()
    }
    private func on(_ name: Notification.Name, _ window: AnyObject, _ act: @escaping @MainActor (Watcher) -> Void) {
      watching.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
        MainActor.assumeIsolated {
          guard let self else { return }
          act(self)
          self.link.objectWillChange.send() // The menu's Full screen says what it does now.
        }
      })
    }
    private func restore() {
      guard let window, link.active, let computer = link.selected else { return }
      if FullPanel.link(window) !== link { FullPanel.take(window, link) }
      closing = false
      returnWork?.cancel()
      link.waitingForPlace = false
      places = WindowPlaces(computer, WindowPlaces.screens)
      apply(computer.opening)
    }
    private func screensChanged() {
      guard link.active, !closing, places != nil else { return }
      let screens = WindowPlaces.screens
      guard places?.arrangement != screens else { return }
      session += 1
      restoring = false
      places?.changed(screens, now: ProcessInfo.processInfo.systemUptime)
      link.waitingForPlace = places?.target != nil
      returnWork?.cancel()
      let work = DispatchWorkItem { [weak self] in
        guard let self, self.link.active, !self.closing,
          let target = self.places?.settled(now: ProcessInfo.processInfo.systemUptime) else { return }
        self.link.waitingForPlace = false
        if self.personalResize || (self.changing && self.personalTurn) { return }
        self.apply(target, returning: true)
      }
      returnWork = work
      DispatchQueue.main.asyncAfter(deadline: .now() + 4, execute: work)
    }
    private func apply(_ place: Computer.WindowPlace, returning: Bool = false, attempt: Int = 0) {
      guard let window, link.active else { return }
      session += 1
      restoring = true
      normal = place.frame
      zoomed = place.zoomed
      // FullPanel.follow already refits the panel on its current screen.
      if !changing && (returning || window.isFull) && place.matches(window.frame, screen: window.screen?.frame,
          full: window.isFull, zoomed: window.isZoomed) {
        places?.exitPlace = place.full ? place : nil
        restoring = false
        return
      }
      if window.isFull || changing {
        // Leaving a native Space is asynchronous. Wait for its didExit before
        // positioning the normal window and, if needed, entering on another display.
        guard attempt < 50 else { restoring = false; return }
        let current = session
        if !changing && attempt.isMultiple(of: 5) { window.turnFullScreen(automatic: true) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
          guard let self, self.session == current, !self.closing else { return }
          self.apply(place, attempt: attempt + 1)
        }
        return
      }
      position(window)
      settle(window, full: place.full, session: session, asked: 0, since: nil)
    }
    private func position(_ window: NSWindow) {
      if let normal, !window.isFull {
        let r = NSRectFromString(normal)
        if r.width >= 680, r != window.frame, NSScreen.screens.contains(where: { $0.visibleFrame.intersects(r) }) {
          window.setFrame(r, display: true)
        }
      }
      if zoomed && !window.isZoomed { window.zoom(nil) }
    }
    /// macOS ignores toggleFullScreen on a window that isn't on screen yet, as
    /// when the app has just started, and while another change runs: look
    /// again until it is full screen.
    private func settle(_ window: NSWindow, full: Bool, session: Int, asked: Int, since: Date?) {
      guard session == self.session, restoring else { return }
      guard link.active else { restoring = false; return }
      var asked = asked, since = since, pause = 0.05
      if window.isVisible && !changing {
        closing = false
        if since == nil { since = Date() }
        let shown = Date().timeIntervalSince(since!)
        if !full {
          // Where it opens is still SwiftUI's for a moment.
          if shown > 0.5 {
            if !zoomed || !window.isZoomed { position(window) }
            if !zoomed { normal = NSStringFromRect(window.frame) }
            restoring = false
            return
          }
        } else if window.isFull || asked == 20 {
          restoring = false; return
        } else if window.occlusionState.contains(.visible) && window.isOnActiveSpace || shown > 2 {
          if !zoomed { position(window); normal = NSStringFromRect(window.frame) }
          window.turnFullScreen(automatic: true)
          asked += 1
          // willEnter came already when macOS took it.
          pause = changing ? 0.05 : 0.5
        }
      }
      DispatchQueue.main.asyncAfter(deadline: .now() + pause) { [weak self, weak window] in
        if let window { self?.settle(window, full: full, session: session, asked: asked, since: since) }
      }
    }
    private func beginExit() {
      screensChanged()
      places?.beginExit()
    }
    private func remember(turn: Bool = false, personal: Bool = false) {
      guard let window, window.isVisible, !changing, !closing,
        link.active, link.desired, !link.changingKind, var computer = link.selected else { return }
      if personal && restoring { session += 1; restoring = false }
      guard !restoring else { return }
      screensChanged()
      guard let screens = places?.arrangement, places?.until == nil || personal, turn || (!window.isFull && !FullPanel.restyling(link)) else { return }
      if personal { link.waitingForPlace = false }
      let full = window.isFull
      if turn && !full, let target = places?.exitPlace {
        places?.exitPlace = nil
        normal = target.frame
        zoomed = target.zoomed
        restoring = true
        position(window)
        restoring = false
      }
      if full, let frame = normal, let screen = window.screen {
        normal = NSStringFromRect(WindowPlaces.onScreen(NSRectFromString(frame), screen.frame, screen.visibleFrame))
      } else if !full {
        zoomed = window.isZoomed
        if !zoomed { normal = NSStringFromRect(window.frame) }
      }
      let place = Computer.WindowPlace(screens: screens, frame: normal, full: full, zoomed: zoomed)
      guard places?.save(place, personal: personal) == true else { return }
      computer.frame = place.frame
      computer.fullScreen = full ? true : nil
      computer.windowPlaces = places?.entries
      link.selected = computer
      link.saveComputer?(computer)
    }
  }
}
