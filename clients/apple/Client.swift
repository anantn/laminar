#if FIXTURE
import notify
#endif
import Combine
import CoreHaptics
import GameController
import MetalKit
import Network
#if os(iOS)
import PhotosUI
#endif
import SwiftUI

// Sample current levels on the session worker. Never dispatch a block per
// hardware callback: a busy decoder must not create a backlog of old input.
private final class Controllers {
  #if os(macOS)
  // Different session workers can finish in either order. Only the one
  // that still owns the controller may change its light, triggers or sensors.
  private static let hardware = NSLock()
  private static weak var owner: Controllers?
  func focus(_ key: Bool) {
    Self.hardware.withLock {
      if key { Self.owner = self }
      else if Self.owner === self { Self.owner = nil }
    }
  }
  #endif
  private var slots = [GCController?](repeating: nil, count: 4)
  private var motors = [Motor?](repeating: nil, count: 4)
  var paused = false {
    didSet {
      #if os(tvOS)
      if steamStarted { SteamPad.shared.rest(paused && !ring) }
      #endif
    }
  }
  #if os(tvOS)
  /// The quick menu has it: at rest for the host, but not in keyboard mode.
  var ring = false
  #endif
  private var discover = 0.0, sample = 0.0
  #if os(tvOS)
    // The slot of a Steam Controller, which only SteamPad can read.
    private var steam: Int?
    private var steamStarted = false
    // View and Menu held together on any controller bring up the bar.
    private var together: Set<Int> = []
    private var actions = [Action](repeating: Action(), count: 16)
    var cancelled = false
  #endif

  // One engine per controller. A new strength replaces the one that plays, and
  // zero stops it, so a long rumble sent in short pieces feels like one.
  // Starting an engine can block, which the session's worker must not.
  private final class Motor {
    private static let queue = DispatchQueue(label: "laminar.motors", qos: .userInteractive)
    private let engine: CHHapticEngine
    private var player: CHHapticPatternPlayer?
    init?(_ c: GCController) {
      guard let engine = c.haptics?.createEngine(withLocality: .default) else { return nil }
      self.engine = engine
      engine.isAutoShutdownEnabled = true
    }
    func play(_ strength: Float, _ seconds: Double) {
      Self.queue.async { self.set(strength, seconds) }
    }
    private func set(_ strength: Float, _ seconds: Double) {
      try? player?.stop(atTime: CHHapticTimeImmediate)
      player = nil
      guard strength > 0 else { return }
      let event = CHHapticEvent(
        eventType: .hapticContinuous,
        parameters: [CHHapticEventParameter(parameterID: .hapticIntensity, value: strength)],
        relativeTime: 0, duration: seconds)
      do {
        try engine.start()
        player = try engine.makePlayer(with: CHHapticPattern(events: [event], parameters: []))
        try player?.start(atTime: CHHapticTimeImmediate)
      } catch { engine.stop() }
    }
  }
  #if FIXTURE && targetEnvironment(simulator)
    private let inject =
      CommandLine.arguments.contains("--pad-test")
      && ["127.0.0.1:49861", "127.0.0.1:49785"].contains(argument("--connect") ?? "")
  #endif

  private func taken(_ slot: Int) -> Bool {
    #if os(tvOS)
    return slot == steam
    #else
    return false
    #endif
  }
  private func state(_ c: GCController) -> Pad {
    var p = Pad()
    p.caps = c.haptics == nil ? 1 : 5
    func axis(_ v: Float) -> Int16 { Int16(clamping: Int((v * 32767).rounded())) }
    func trigger(_ v: Float) -> UInt8 { UInt8(clamping: Int((v * 255).rounded())) }
    let buttons: [GCControllerButtonInput?]
    if let g = c.extendedGamepad {
      p.caps |= 2
      p.lx = axis(g.leftThumbstick.xAxis.value)
      p.ly = axis(g.leftThumbstick.yAxis.value)
      p.rx = axis(g.rightThumbstick.xAxis.value)
      p.ry = axis(g.rightThumbstick.yAxis.value)
      p.lt = trigger(g.leftTrigger.value)
      p.rt = trigger(g.rightTrigger.value)
      buttons = [
        g.buttonA, g.buttonB, g.buttonX, g.buttonY, g.leftShoulder, g.rightShoulder,
        g.leftThumbstickButton, g.rightThumbstickButton, g.dpad.up, g.dpad.down, g.dpad.left,
        g.dpad.right, g.buttonMenu, g.buttonOptions, g.buttonHome,
      ]
    } else if let g = c.microGamepad {
      buttons = [
        g.buttonA, nil, g.buttonX, nil, nil, nil, nil, nil, g.dpad.up, g.dpad.down,
        g.dpad.left, g.dpad.right, g.buttonMenu,
      ]
    } else {
      return Pad()
    }
    for (i, button) in buttons.enumerated() where button?.isPressed == true {
      p.buttons |= 1 << i
    }
    p.add(c)
    return p
  }

  /// The session ended: no stiff triggers, sensors or direct reading are left.
  func release() {
    #if os(macOS)
    Self.hardware.lock()
    defer { Self.hardware.unlock() }
    #endif
    for c in slots.compactMap({ $0 }) {
      #if os(macOS)
      if let owner = Self.owner, owner !== self { break }
      #endif
      if c.motion?.sensorsRequireManualActivation == true { c.motion?.sensorsActive = false }
      guard let g = c.extendedGamepad as? GCDualSenseGamepad else { continue }
      g.leftTrigger.setModeOff()
      g.rightTrigger.setModeOff()
    }
    slots = [nil, nil, nil, nil]
    motors = [nil, nil, nil, nil]
    #if os(tvOS)
    if steamStarted { SteamPad.shared.rest(true); SteamPad.shared.stop() }
    (steam, steamStarted) = (nil, false)
    together.removeAll()
    discover = 0
    #endif
  }
  // What a game sent to its copy of the controller.
  private func play(_ f: Feel, _ i: Int) {
    let b = withUnsafeBytes(of: f.data) { [UInt8]($0.prefix(Int(f.length))) }
    #if os(tvOS)
    if i == steam {
      if f.kind == 1 && b.count == 5 { SteamPad.shared.pulse(low: b[0], high: b[1], ms: Int(b[4])) }
      if f.kind == 2 { SteamPad.shared.haptic(Data(b)) }
      return
    }
    #endif
    guard let c = slots[i] else { return }
    switch (f.kind, b.count) {
    case (1, 5): buzz(i, c, b[0..<4].max()!, b[4])
    case (3, 3): c.light?.color = GCColor(red: Float(b[0]) / 255, green: Float(b[1]) / 255, blue: Float(b[2]) / 255)
    case (5, 22):
      guard let g = c.extendedGamepad as? GCDualSenseGamepad else { return }
      TriggerEffect([UInt8](b[0..<11]))?.apply(to: g.leftTrigger)
      TriggerEffect([UInt8](b[11...]))?.apply(to: g.rightTrigger)
    default: break
    }
  }
  private func buzz(_ i: Int, _ c: GCController, _ strength: UInt8, _ ms: UInt8) {
    if motors[i] == nil { motors[i] = Motor(c) }
    motors[i]?.play(Float(strength) / 255, Double(ms) / 1000)
  }

  func poll(_ handle: OpaquePointer, link: Link? = nil) {
    let now = CACurrentMediaTime()
    guard now >= sample else { return }
    sample = now + 0.007
    #if os(macOS)
    Self.hardware.lock()
    defer { Self.hardware.unlock() }
    let paused = Self.owner !== self
    #elseif os(tvOS)
    // Even a change of focus shorter than one poll ends holds and repeats.
    let paused = self.paused || cancelled
    cancelled = false
    #endif
    if now >= discover {
      discover = now + 0.2
      #if os(tvOS)
      // Should tvOS learn the Steam Controller too, it must not count twice.
      let direct = SteamPad.shared.state != nil
      let current = GCController.controllers().filter {
        $0.extendedGamepad != nil && !(direct && $0.productCategory.contains("Steam"))
      }
      #else
      let current = GCController.controllers()
      #endif
      for i in slots.indices where !current.contains(where: { $0 === slots[i] }) {
        slots[i] = nil
        motors[i] = nil
      }
      #if os(tvOS)
      if !steamStarted && SteamPad.allowed {
        steamStarted = true
        SteamPad.shared.start()
        SteamPad.shared.rest(self.paused && !ring)
      }
      if SteamPad.shared.state == nil { steam = nil }
      else if steam == nil { steam = slots.firstIndex { $0 == nil } }
      #endif
      for c in current where !slots.contains(where: { $0 === c }) {
        guard let i = slots.indices.first(where: { slots[$0] == nil && !taken($0) }) else { continue }
        slots[i] = c
        #if !os(macOS)
        if c.motion?.sensorsRequireManualActivation == true { c.motion?.sensorsActive = true }
        #endif
      }
      #if os(macOS)
      if !paused {
        for c in current where c.motion?.sensorsRequireManualActivation == true && c.motion?.sensorsActive == false {
          c.motion?.sensorsActive = true
        }
      }
      #endif
    }
    for i in slots.indices {
      var p = slots[i].map(state) ?? Pad()
      #if os(tvOS)
      let direct = i == steam ? SteamPad.shared.state : nil
      if let direct { p = direct.pad }
      // Bits 12 and 13 are Menu and View (Options) on every controller,
      // the Steam Controller's included (SteamPad.State.names).
      let both = p.buttons & (1 << 12 | 1 << 13) == 1 << 12 | 1 << 13
      if both && !paused && !together.contains(i) {
        DispatchQueue.main.async { NotificationCenter.default.post(name: .init("PadBar"), object: nil) }
      }
      if both { together.insert(i) } else if p.buttons & (1 << 12 | 1 << 13) == 0 { together.remove(i) }
      #endif
      // At rest while the menu has the controller. Without its caps the host
      // would take it for unplugged.
      if paused {
        var rest = Pad()
        (rest.caps, rest.kind) = (p.caps, p.kind)
        p = rest
      }
      #if FIXTURE && targetEnvironment(simulator)
        if inject && i == 0 {
          let tick = Int(now * 250)
          p.caps = 7
          p.buttons = 1 << ((tick / 40) % 15)
          p.lx = Int16(tick % 255 - 127) * 258
          p.ly = -p.lx
          p.rx = Int16(tick / 2 % 255 - 127) * 258
          p.ry = -p.rx
          p.lt = UInt8(tick % 256)
          p.rt = 255 - p.lt
        }
      #endif
      p.index = UInt8(i)
      #if os(tvOS)
      let n = live_pad_desk(handle, &p, &actions, UInt32(actions.count), paused)
      if n > 0 {
        let batch = Array(actions.prefix(Int(n)))
        if let direct, !paused { SteamPad.shared.desktop(batch, direct) }
        DispatchQueue.main.async { link?.surface?.deskPad(batch, at: now) }
      }
      if direct?.classic == true { p = SteamPad.game(p) }
      #endif
      _ = live_pad(handle, &p)
      var feel = Feel()
      feel.index = p.index
      #if os(macOS)
      if paused {
        while live_feel(handle, &feel) > 0 {}
        _ = live_rumble(handle, p.index, 0, 0)
        continue
      }
      #endif
      while live_feel(handle, &feel) > 0 { play(feel, i) }
      guard p.caps & 4 != 0 else { continue }
      let pulse = live_rumble(handle, p.index, 0, 0)
      guard pulse > 0 else { continue }
      #if FIXTURE && targetEnvironment(simulator)
        if inject {
          FileHandle.standardError.write(Data("rumble,\(i),\(pulse >> 8),\(pulse & 255)\n".utf8))
          continue
        }
      #endif
      #if os(tvOS)
      if i == steam {
        SteamPad.shared.pulse(strength: UInt8(pulse >> 8), ms: Int(pulse & 255))
        continue
      }
      #endif
      guard let c = slots[i] else { continue }
      buzz(i, c, UInt8(pulse >> 8), UInt8(pulse & 255))
    }
  }
}

// tvOS has no writable Documents directory. Keep Mac diagnostics out of user documents.
#if os(iOS)
let viewerDirectory = URL.documentsDirectory
#elseif UI_TEST
let viewerDirectory = URL.temporaryDirectory.appendingPathComponent("laminar-ui-test")
#else
let viewerDirectory = URL.cachesDirectory.appendingPathComponent(Bundle.main.bundleIdentifier ?? "in.kix.laminar.live")
#endif

// Command mode opens on two quick taps of Command (Ctrl on Windows and
// Linux) with nothing in between. Global hotkey apps cannot claim it, and
// a held key or a shortcut that uses it never counts.
struct DoubleTap {
  private var down = -1.0, last = -1.0
  static let window = 0.3
  mutating func control(pressed: Bool, at now: Double) -> Bool {
    if pressed {
      down = now
      return false
    }
    defer { down = -1 }
    guard down >= 0, now - down < Self.window else { last = -1; return false }
    if last >= 0, now - last < Self.window {
      last = -1
      return true
    }
    last = now
    return false
  }
  mutating func other() { down = -1; last = -1 }
}

final class Link: ObservableObject, @unchecked Sendable {
  let toggleControls = PassthroughSubject<Void, Never>()
  #if os(iOS) || os(macOS)
  @MainActor lazy var menu = QuickMenu()
  #endif
  #if os(macOS)
  weak var sessions: Sessions?
  var streamID = ""
  private static let numbers = NSLock()
  private static var number: UInt32 = 0
  let clipboardWindow: UInt32 = numbers.withLock { number += 1; return number }
  /// The picture's window is full screen now, however it came to be.
  @MainActor var fills: Bool { surface?.window?.isFull == true }
  /// The points of the picture beside the camera while it has the whole display (FullPanel), else 0.
  @Published var strip: CGFloat = 0
  var waitingForPlace = false
  /// Keep the current desktop while the window moves between kinds of full screen.
  var changingKind = false { didSet { if changingKind { pendingResize?.cancel() } } }
  #endif
  /// The quick menu as arranged for this computer.
  @Published var own = OwnBar() { didSet { follow() } }
  private var follows: AnyCancellable?
  private func follow() {
    follows = own.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
  }
  /// Three fingers tapped on the picture: show or hide the keyboard.
  let toggleKeyboard = PassthroughSubject<Void, Never>()
  var controlTap = DoubleTap()
  // While the controls are open, single letters act on the viewer:
  // F full screen, R lock mouse, Q end. Same letters everywhere.
  var controlsOpen = false { didSet { if controlsOpen != oldValue { keyboardChanged() } } }
  private func keyboardChanged() {
    #if os(macOS)
    if surface != nil { MainActor.assumeIsolated { FullPanel.bars() } }
    #endif
  }
  let audio = ClientAudio()
  #if !os(tvOS)
  let dictation: Dictation
  init() {
    dictation = Dictation(audio)
    audio.computer = { [weak self] in self?.selected?.id }
    audio.explain = { [weak self] waits in
      guard let self else { return }
      dictation.notice.send(waits ? T("Your microphone is shared only while an app on \(hostName) uses it.")
        : T("\(hostName) is using your microphone."))
    }
    // "Keep session logs" (LogsToggle), in force before the first session.
    _ = live_logs(UserDefaults.standard.object(forKey: "logs") as? Bool == false ? 0 : 1)
  }
  #endif
  private let controllers = Controllers()
  #if os(tvOS)
  func cancelControllers() {
    worker.async { self.controllers.cancelled = true }
  }
  #endif
  func pauseControllers(_ paused: Bool) {
    #if os(macOS)
    controllers.focus(!paused && beside == nil)
    #elseif os(tvOS)
    pauseControllers(paused, ring: false)
    #else
    worker.async { self.controllers.paused = paused }
    #endif
  }
  #if os(tvOS)
  func pauseControllers(_ paused: Bool, ring: Bool) {
    worker.async { [controllers] in (controllers.ring, controllers.paused) = (ring, paused) }
  }
  #endif
  @Published var gameHz = Int(argument("--game-hz") ?? "") ?? 0
  // Only the serial worker touches Live. The UI takes the newest
  // complete picture and the latest independent input state in one swap.
  struct Picture {
    let sample: Sample
    let surface: CVPixelBuffer?
    let base, movie: [UInt8]
    var pumped = UInt64(CACurrentMediaTime() * 1e9)
  }
  var newest: Picture?
  /// Longest wait of a frame posted to the main thread since the worker
  /// last told the session logs (under `lock`).
  var mainLate: UInt64 = 0
  var state = Sample()
  @MainActor var pointerInput: UInt64 = 0
  @MainActor var inputBase: UInt64 = 0
  @MainActor var prediction: SIMD2<Float>?
  var shapeVersion = 0
  var shape: (Sprite, [UInt8], UInt32)?
  var currentPath = ""
  private var base = [UInt8](), movie = [UInt8]()
  private var cursor = [UInt8](repeating: 0, count: Int(SPRITE_SIDE * SPRITE_SIDE * 4))
  // Files on their way, as shown: the worker's, and the screen's.
  private var copyingNow = "", copyingAt = 0.0
  @Published var copying = ""
  #if os(iOS)
  // Files copied on the computer: their number, and what they are.
  private var offeredNow: UInt32 = 0
  @Published var offered: (id: UInt32, text: String)?
  let copyNotice = PassthroughSubject<String, Never>()
  #endif
  private var timer: DispatchSourceTimer?
  private var readable: DispatchSourceRead?
  func selectRate(_ hz: Int) {
    guard hz != gameHz else { return }
    gameHz = hz
    if active && desired && !suspended && reconnecting == nil {
      stop(drain: false, resizing: true)
      connect()
    }
  }
  let worker = DispatchQueue(label: "session", qos: .userInteractive)
  let lock = NSLock()
  /// The device changed networks (Wi-Fi to mobile and back) since this
  /// session began. Its old address is gone, so a silent session won't
  /// come back: dial again from MOVED_SILENT_MS, when the host takes a new
  /// one, instead of waiting out HOST_SILENT_MS (Android does the same).
  fileprivate var networkMoved = false
  private var networks: NWPathMonitor?
  private static let movedSilentMs: UInt64 = 3_000
  private func watchNetworks() {
    guard networks == nil else { return }
    let monitor = NWPathMonitor()
    var seen: String?
    monitor.pathUpdateHandler = { [weak self] path in
      // The network in use: the first real interface, past a VPN's tunnel
      // (Tailscale's stays first while Wi-Fi gives way to mobile).
      let real = path.availableInterfaces.first { $0.type != .other && $0.type != .loopback }
      let now = path.status == .satisfied ? real.map { "\($0.name)" } ?? "" : ""
      defer { seen = now }
      guard let self, let before = seen, before != now, !now.isEmpty else { return }
      self.lock.withLock { self.networkMoved = true }
    }
    monitor.start(queue: DispatchQueue(label: "in.kix.laminar.networks"))
    networks = monitor
  }
  let presentations = DispatchGroup()
  private var closing = false
  private(set) var session: Session?
  // The session worker owns this reference until Live has drained releases.
  private var attached: LockedRun?
  @MainActor func attachLocked(_ reader: LockedRun) {
    #if !UI_TEST
    let revision = self.revision
    worker.async { [self] in
      guard pumping, run == revision, let session, state.controlling != 0, state.locked != 1,
        live_locked_control(session.handle, reader.live) >= 0 else {
        return DispatchQueue.main.async { self.lockedScreens.stopDesk(reader) }
      }
      attached = reader
    }
    #endif
  }
  func detachLocked(_ reader: LockedRun) {
    guard attached === reader else { return }
    if let session { _ = live_locked_control(session.handle, nil) }
    attached = nil
  }
  private var account = ""
  // Fresh-only dials beside the running session (live_fresh_due), all on
  // the worker. A dial that connects waits in `ready` while the running
  // session ends without Leave; connect() then takes it instead of dialing.
  // Only the session in `session` is ever stepped, so two never draw or
  // sound at once.
  private var ready: Session?
  /// Set on each connect: makes a new session like the running one.
  private var freshDial: (() -> Session)?
  private var freshRoute = ""
  private var freshConnect: ((Session) -> Bool)?
  /// Ends every fresh dial on its way: its session, if one comes, is closed.
  private var freshEpoch = 0
  private var freshDials = 0
  private var freshAt = 0.0
  // On the worker, a retry behind the prompt must not start a parallel dial.
  private var promptDial = false
  private let freshQueue = DispatchQueue(label: "fresh dial", attributes: .concurrent)
  var selected: Computer? {
    didSet {
      #if !os(tvOS)
      leaveLocked(unless: selected)
      #endif
    }
  }
  var didConnect: ((Computer) -> Void)?
  func forget(_ host: String, completion: @escaping () -> Void) {
    status = T("Removing…")
    worker.async {
      if self.account == host {
        self.lock.withLock { self.session = nil }
      }
      let removed = Session.forget(host)
      #if os(macOS)
      if removed { FrameRows.remove(host) }
      #endif
      DispatchQueue.main.async {
        if removed {
          completion()
          self.selected = nil
          self.code = ""
        }
        self.status = removed ? "" : T("Couldn’t remove this computer. Try again.")
      }
    }
  }
  #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
  var flight: Flight?
  /// The same one, for the main thread: while its stream is on screen.
  var shown: Flight?
  #endif
  weak var surface: Surface?
  var pumping = false
  var run = 0
  @Published var address = argument("--connect") ?? UserDefaults.standard.string(forKey: "address") ?? ""
  var code = argument("--code") ?? ""
  @Published var rendezvous = ""
  var stun = ""
  var alternate = ""
  /// Addresses to try in turn for a direct connection (Computer.candidates).
  var candidates: [String] = []
  /// The address found nearby, tried first: it hasn't proven anything.
  var announced: String?
  /// The address the last direct connection answered on.
  private(set) var answered = ""
  var width = 1280, height = 800, density = 1
  var streamWidth = 1280, streamHeight = 800
  var phoneSession = false
  var mirror = false
  @Published var controlling = false { didSet { if controlling != oldValue { keyboardChanged() } } }
  /// The computer takes what is copied or chosen here.
  @Published var takesCopies = false
  #if os(iOS)
  /// While a paste is on its way: the keys pressed since, how many pastes there
  /// were, and whether iOS asked the person.
  private var behind: [() -> Void]?
  private var behindFor: String?
  private var turn = 0
  var asked = false
  #if FIXTURE
  private static var copies: Int32 = 0
  #endif
  #endif
  /// The host holds keys down for as long as they are held here.
  var physicalKeys = false
  /// Command or Option held here, by key: whether it went down on the host
  /// yet. They go down there only with the next key sent as a key.
  var waiting: [UInt16: Bool] = [:]
  /// Command pressed on its own (Windows and Linux hosts): opens Start
  /// there as the Windows key would, unless a second press makes it the
  /// double tap for the bar. Anything else meanwhile (a key, a click, a
  /// scroll, another modifier, leaving the window) clears it.
  var loneCommand: (key: UInt16, at: Double)?
  var loneSend: DispatchWorkItem?
  var loneDoubled = false
  func clearLone() {
    loneCommand = nil
    loneSend?.cancel()
    loneSend = nil
  }
  /// Keys of this Mac held down on the host now, and as which key there.
  var heldHere: [UInt16: UInt16] = [:]
  #if os(tvOS)
  var keySources = TVHolds()
  #endif
  /// On a Windows or Linux computer Command with another key is Ctrl, unless
  /// the person chose the Windows key for it (More, for each computer).
  /// Command by itself is the Windows key either way.
  @Published private(set) var commandCtrl = true
  var turnsCommand: Bool { commandCtrl && !remoteMac }
  static func commandCtrl(_ id: String) -> Bool {
    UserDefaults.standard.object(forKey: "commandCtrl.\(id)") as? Bool ?? true
  }
  func setCommandCtrl(_ on: Bool) {
    keysUp() // none stays down as what it was before
    commandCtrl = on
    if let id = selected?.id { UserDefaults.standard.set(on, forKey: "commandCtrl.\(id)") }
  }
  /// Between Tabs the app switcher needs Alt to stay down.
  var commandIsAlt = false
  func turnCommand(alt: Bool, modifiers: UInt16) {
    guard turnsCommand, commandIsAlt != alt else { return }
    for key: UInt16 in [55, 54] where waiting[key] == true {
      macKey(key, down: false, modifiers: modifiers & ~1)
      waiting[key] = false
    }
    commandIsAlt = alt
  }
  /// The modifiers as the computer gets them (Command 1, Alt 2, Control 4).
  func there(modifiers m: UInt16) -> UInt16 { turnsCommand && m & 1 != 0 ? m & ~1 | (commandIsAlt ? 2 : 4) : m }
  // A new session knows nothing about the desktop until the host tells it.
  @Published private var lockedReport: UInt32?
  var macLocked: Bool {
    get { (lockedReport ?? 0) != 0 }
    set { reportLocked(newValue ? 1 : 0) }
  }
  var hostAsks: Bool {
    get { lockedReport == 2 }
    set { reportLocked(newValue ? 2 : macLocked ? 1 : 0) }
  }
  func reportLocked(_ screen: UInt32?) {
    guard lockedReport != screen else { return }
    lockedReport = screen
    #if !os(tvOS)
    tellLocked(screen)
    #endif
  }
  private var adminSince: CFTimeInterval?
  @Published var adminFront = false
  @Published var administrator: String?
  @Published var adminAccess: Bool?
  @Published private var adminMissing = false
  func refreshAdmin() {
    adminAccess = LockedAccess.desk(selected) ? LockedAccess.available(selected, prompt: true) : nil
  }
  @MainActor func reportAdmin(_ on: Bool, at now: CFTimeInterval) {
    let window = lockedScreens.window(at: now)
    let app: String?
    if case .control(let name) = window { app = name } else { app = nil }
    if administrator != app { administrator = app }
    if adminMissing != (window == .missing) { adminMissing = window == .missing }
    if app != nil || (!on && window != .take) { adminSince = nil }
    else if adminSince == nil { adminSince = now }
    let show = adminSince.map { now - $0 >= 1 } ?? false
    if adminFront != show {
      if show { refreshAdmin() }
      adminFront = show
    }
  }
  var adminNotice: String {
    #if os(iOS)
    let action = T("Laminar can’t control it. Tap another window or the taskbar.")
    #else
    let action = T("Laminar can’t control it. Click another window or the taskbar.")
    #endif
    return T("A window on \(hostName) is running as administrator") + "\n" + action
  }
  #if !os(tvOS)
  @MainActor var adminWords: (text: String, action: String?) {
    guard let adminAccess, !adminMissing || lockedScreens.deskRefused else { return (adminNotice, nil) }
    let title = T("A window on \(hostName) is running as administrator")
    if adminAccess && !lockedScreens.deskRefused { return (title, T("Take control")) }
    #if os(iOS)
    let move = T("This device can’t control it. Tap another window or the taskbar.")
    #else
    let move = T("This device can’t control it. Click another window or the taskbar.")
    #endif
    let allow = T("On \(hostName), choose “Allow administrator access” under Paired devices.")
    return (title + "\n" + move + "\n" + allow, nil)
  }
  @MainActor func takeControl() {
    guard let selected, adminFront, !lockedScreens.deskRefused, controlling, !macLocked, !suspended, !lost, reconnecting == nil else { return }
    lockedScreens.show(selected, at: answered, locked: false, prompt: true, take: true, session: self)
  }
  #endif
  enum PermissionNotice { case allowed, connected, retrying }
  func permissionNotice(_ state: PermissionNotice) -> String {
    let title = T("\(hostName) is asking for permission")
    switch state {
    case .allowed: return title
    case .connected: return title + "\n" + T("End the session to answer the prompt on \(hostName).")
    case .retrying: return title + "\n" + T("Someone needs to respond at \(hostName).")
    }
  }
  /// The Mac login window, Linux greeter or Windows locked screens.
  let lockedScreens = LockedLink()
  #if !os(tvOS)
  var macSession: Bool { remoteMac || selected?.mac == true }
  var windowsLocked: Bool { macLocked && !macSession && selected?.windows == true }
  @Published var loginWarning = ""
  private func leaveLocked(unless computer: Computer?) {
    guard Thread.isMainThread else { return DispatchQueue.main.async { self.leaveLocked(unless: self.selected) } }
    MainActor.assumeIsolated { lockedScreens.leave(unless: computer) }
  }
  /// Nil once the session is lost.
  private func tellLocked(_ locked: UInt32?) {
    guard Thread.isMainThread else { return DispatchQueue.main.async { self.tellLocked(locked) } }
    MainActor.assumeIsolated { lockedScreens.told(locked) }
  }
  @MainActor func showLocked() {
    guard let selected else { return }
    let away = self.away
    let prompt = away ? retryAsking : hostAsks
    guard away ? (!active || lost) : (windowsLocked && selected.windows == true) else { return }
    if prompt && (lockedScreens.refused || lockedScreens.deskRefused) { return }
    if away && prompt { return answerPrompt() }
    // A wake retry could dial again while the login window opens.
    if selected.greeterOnly && !active {
      waking = nil
      desired = false
    }
    surface?.cancelInput()
    (lost, signedOut, status) = (false, false, "")
    // Signed in from here: the host starts with the desktop, which takes a while.
    lockedScreens.done = { [weak self] in
      guard let self, !prompt, away || !self.active else { return }
      self.afterMacSignIn = selected.greeterOnly
      self.restarting = Date()
      self.reconnectNow()
    }
    let (turn, hadStream) = (connects, active)
    // A sheet that is still going away would swallow the page.
    DispatchQueue.main.asyncAfter(deadline: .now() + (away ? 0.6 : 0)) {
      // Somebody may have chosen another one since.
      guard self.selected?.id == selected.id, self.selected?.pinID == selected.pinID else { return }
      if selected.greeterOnly && (self.connects != turn || self.active != hadStream) { return }
      guard !self.suspended, away || (self.windowsLocked && self.hostAsks == prompt && self.connects == turn) else { return }
      self.lockedScreens.show(selected, at: self.answered, locked: away ? nil : self.macLocked, prompt: prompt, session: away ? nil : self)
    }
    if !away { Task { await passClock() } }
  }
  /// After locking, Windows first shows its clock, on the ordinary desktop, where
  /// the service sees nothing. A key takes it away, and then the password is there.
  /// F15 does nothing in a program, should the PC have been unlocked just now.
  @MainActor private func passClock() async {
    var pressed: Date?
    while true {
      try? await Task.sleep(for: .milliseconds(200))
      guard lockedScreens.open, !macSession else { return }
      if lockedScreens.waits, macLocked, !hostAsks, pressed.map({ $0.timeIntervalSinceNow < -3 }) ?? true {
        pressed = Date()
        combo([106])
      }
    }
  }
  /// Looks again and again, for as long as the caller waits.
  @MainActor func lookForSignIn() async {
    #if UI_TEST
    if signedOut { return }  // The sheet already has its answer.
    #endif
    if retryAsking || signedOut && lost { return }  // Seen while reconnecting.
    signedOut = false
    loginWarning = ""
    guard !active || lost, !takenOver, endedWhy == 0, !busyElsewhere, !mustPair, !forgotten,
      let computer = selected, computer.canSignIn else { return }
    var pause = 3.0
    while !Task.isCancelled {
      let route = LockedAccess.route(computer)
      guard route != .off else { return }
      if route == .changed {
        if selected?.id == computer.id { loginWarning = computer.loginChanged }
        return
      }
      if await LockedAccess.answers(hosts: computer.bares(answered)) {
        if !Task.isCancelled, selected?.id == computer.id, selected?.pinID == computer.pinID, !active || lost { signedOut = true }
        return
      }
      try? await Task.sleep(for: .seconds(pause))
      pause = min(15, pause * 1.2)
    }
  }
  #endif
  /// Touch (the default): fingers act where they land, as on a touch screen
  /// Mac. Pointer: the screen is a trackpad. Remembered across sessions.
  @Published var direct = UserDefaults.standard.object(forKey: "input.touch") as? Bool ?? true
  #if os(iOS)
  @MainActor func switchMode() {
    surface?.cancelInput()
    consumeModifiers(clearAll: true)
    direct.toggle()
    UserDefaults.standard.set(direct, forKey: "input.touch")
    #if !targetEnvironment(simulator)
    flight?.view(zoom: surface?.view.zoom ?? 1, touch: direct)
    #endif
    if !direct { surface?.followPointer() }
  }
  #endif
  @Published private var latch = Modifiers()
  var modifiers: UInt16 { latch.active }
  /// For the fingers (touch.rs), which take one-shot modifiers as they click.
  var latchState: Modifiers {
    get { latch }
    set { if newValue.active != latch.active || newValue.locked != latch.locked { latch = newValue } }
  }
  var locked: UInt16 { latch.locked }
  @Published var zoomed = false
  var lastZoom: Float = 2
  var remoteWindows = false
  var remoteMac = false
  #if os(iOS)
  weak var pad: UIView?
  /// A retained frame from the last connection keeps its old treatment.
  @Published var pictureRevision: Int?
  /// The area around the picture is trackpad too in pointer mode.
  weak var backdrop: UIView?
  var modifierLabels: [String] { remoteWindows ? [T("Win"), T("Alt"), T("Ctrl"), "⇧"] : ["⌘", "⌥", "⌃", "⇧"] }
  var modifierNames: [String] { remoteWindows ? [T("Windows"), T("Alt"), T("Control"), T("Shift")] : [T("Command"), T("Option"), T("Control"), T("Shift")] }
  /// Most used first: Ctrl leads on Windows, ⌘ on a Mac.
  var modifierOrder: [Int] { remoteWindows ? [2, 1, 0, 3] : [0, 1, 2, 3] }
  func toggleModifier(_ bit: UInt16, doubleTap: Bool = false) {
    live_modifiers(&latch, bit, doubleTap)
    UISelectionFeedbackGenerator().selectionChanged()
  }
  #endif
  func consumeModifiers(clearAll: Bool = false) {
    if clearAll || modifiers != locked { live_modifiers(&latch, 0, clearAll) }
  }
  #if os(iOS)
  weak var keys: Keys?
  var keyboardFrame = CGRect.null
  #endif
  var native = true
  @Published var revision = 0
  private var windowSize = CGSize.zero
  private(set) var screenScale: CGFloat = 1
  @Published var division: CGRect?
  private var pendingResize: DispatchWorkItem?
  /// When this viewer last dialled. A host makes a new desktop for every
  /// connect (on a PC its monitors go off and on), so sizes that arrive while
  /// a window or screen is still settling make one connect, not several.
  private var dialled = Date.distantPast
  @Published var halfOpen = false
  #if os(iOS)
  /// The window's safe area, set by the session view before it asks for a size.
  var safe = EdgeInsets()
  #endif
  func posture(_ half: Bool) {
    // While the angle is changing keep pushing back the trailing edge.
    // The division can arrive after the status, or disappear before it.
    guard halfOpen != half else {
      if half && division == nil && active { resize(windowSize, screenScale) }
      return
    }
    halfOpen = half
    resize(windowSize, screenScale)
  }
  func resize(_ size: CGSize, _ scale: CGFloat) {
    guard size.width > 0, size.height > 0 else { return }
    windowSize = size
    screenScale = scale
    #if os(macOS)
    if changingKind { return }
    #endif
    #if os(iOS)
    let fit = Fit(size, safe, phone: UIDevice.current.userInterfaceIdiom == .phone,
                  panel: Panels(size, halfOpen, division).display)
    let display = fit.asked
    #else
    let display = Panels(size, halfOpen, division).display
    #endif
    var w = Int((display.width * scale).rounded())
    var h = Int((display.height * scale).rounded())
    #if !os(macOS)
    // No keyboard and mouse here: ask for a desktop in this screen's shape
    // but big enough to work in, by core's one rule for every such viewer.
    var asked = Int(scale)
    if native {
      var dw: UInt32 = 0, dh: UInt32 = 0, ds: UInt32 = 0
      live_touch_desktop(display.width, display.height, scale, &dw, &dh, &ds)
      // Ask in points at 1x, with the preferred scale beside it (see
      // live_desktop_scale): a host that draws at 2x doubles it, any other
      // gives readable 1x text rather than a 2x desktop at 100%.
      let ds1 = max(1, Int(ds))
      w = Int(dw) / ds1 / 8 * 8
      h = Int(dh) / ds1 / 8 * 8
      #if os(iOS)
      w = fit.desktopWidth(w, height: h)
      #endif
      asked = 1
    }
    #else
    let asked = Int(scale)
    #endif
    // Advertise the fitted drawable, including custom desktop modes.
    if !native {
      let fit = min(1, Double(w) / Double(desktopWidth), Double(h) / Double(desktopHeight))
      w = Int(Double(desktopWidth) * fit)
      h = Int(Double(desktopHeight) * fit)
    }
    #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--inner-test") {
        w = 2007
        h = 2853
      } else if CommandLine.arguments.contains("--display-test") {
        w = 1920
        h = 1080
        native = false
        density = 1
      }
    #endif
    #if os(macOS)
    // Fit Retina and full-screen drawables into the existing negotiated size limits.
    let ratio = min(1.0, 3840 / Double(max(w, h)), sqrt(3840 * 2160 / Double(w * h)))
    w = Int(Double(w) * ratio)
    h = Int(Double(h) * ratio)
    #endif
    pendingResize?.cancel()
    #if FIXTURE
    FileHandle.standardError.write(Data("resize,\(size.width)x\(size.height),\(halfOpen),\(w)x\(h),was \(width)x\(height)\n".utf8))
    #endif
    guard w >= 120, h >= 120, w != width || h != height else { return }
    let apply = DispatchWorkItem { [weak self] in
      guard let self else { return }
      self.width = w
      self.height = h
      if self.native { self.density = asked }
      if self.mirror && self.active { return }
      if self.active && self.desired && !self.suspended && self.reconnecting == nil {
        #if FIXTURE
        self.lock.withLock { self.gapStart = CACurrentMediaTime() }
        #endif
        self.stop(drain: false, resizing: true)
        self.connect()
      }
    }
    if active {
      // Wait for the last of a turn, a fold, a window growing or going full
      // screen: each new size waits this long again (the item is cancelled
      // above), and the first seconds after a connect wait longer.
      let settling = max(0, 2.5 - Date().timeIntervalSince(dialled))
      #if os(macOS)
      let least = 0.6  // a window going full screen takes about this long
      #else
      let least = halfOpen && division == nil ? 1.25 : 0.32
      #endif
      let delay = max(least, settling)
      pendingResize = apply
      settle(apply, after: delay)
    } else {
      apply.perform()
    }
  }
  /// Runs a resize once nothing is being dragged: a Mac window's edge that
  /// is still held gives many sizes but only its last one counts.
  private func settle(_ apply: DispatchWorkItem, after delay: Double) {
    DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
      guard let self, !apply.isCancelled else { return }
      #if os(macOS)
      if self.waitingForPlace || self.surface?.window?.inLiveResize == true { return self.settle(apply, after: 0.3) }
      #endif
      apply.perform()
    }
  }
  #if os(macOS)
  @MainActor static func streamScreen(_ c: Computer?) -> NSScreen? {
    if let frame = c?.opening.frame {
      let rect = NSRectFromString(frame)
      if let screen = NSScreen.screens.first(where: { $0.frame.contains(NSPoint(x: rect.midX, y: rect.midY)) }) { return screen }
    }
    return NSScreen.main
  }
  /// The inside of the stream window as it will open for this computer
  /// (MacInput's Watcher puts it back as it was left): its screen when it
  /// was full screen, else its last frame, else the window's default size.
  /// Dialling at this size spares the host a new desktop a second later.
  @MainActor static func streamSize(_ c: Computer?) -> CGSize {
    let standard = standardInside(NSScreen.main?.visibleFrame)
    guard let c else { return standard }
    let opening = c.opening
    if opening.full, let screen = streamScreen(c) {
      var size = screen.frame.size
      // On a MacBook the menu bar can be a point taller than the camera strip.
      let strip = FullPanel.strip(screen)
      if c.fullScreenStyle == .macOS && strip > 0 { size.height -= max(strip, screen.frame.maxY - screen.visibleFrame.maxY) }
      return size
    }
    let frame = opening.zoomed ? streamScreen(c)?.visibleFrame : opening.frame.map(NSRectFromString)
    if let frame, frame.width >= 680, NSScreen.screens.contains(where: { $0.visibleFrame.intersects(frame) }) {
      return NSWindow.contentRect(forFrameRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable]).size
    }
    return standard
  }
  /// The stream window's default 1280x800 less its title bar, as AppKit opens
  /// it: shrunk to the screen's visible part (menu bar and Dock), as on a
  /// 1440x900 screen where it opens 762 high inside, not 768.
  static func standardInside(_ visible: CGRect?) -> CGSize {
    var frame = CGRect(x: 0, y: 0, width: 1280, height: 800)
    if let visible, visible.width > 0, visible.height > 0 {
      frame.size = CGSize(width: min(frame.width, visible.width), height: min(frame.height, visible.height))
    }
    return NSWindow.contentRect(forFrameRect: frame, styleMask: [.titled, .closable, .miniaturizable, .resizable]).size
  }
  #endif
  var desktopWidth = 1280, desktopHeight = 800
  #if FIXTURE
  /// Turn/fold test: when the old session was closed for a new size.
  var gapStart: Double?
  #endif
  var suspended = false
  // The same ask may still be waiting when the app comes back.
  private var pairWasAway = false
  #if !os(macOS)
  private var pairTask = UIBackgroundTaskIdentifier.invalid
  #endif
  @MainActor func suspend() {
    guard !suspended else { return }
    suspended = true
    lockedScreens.stopDesk()
    promptRetry?.cancel()
    guard code == newCode && !active else {
      stop(drain: false, away: true)
      return
    }
    pairWasAway = true
    #if !os(macOS)
    pairTask = UIApplication.shared.beginBackgroundTask { [weak self] in
      self?.endPairTask()
    }
    #endif
  }
  @MainActor private func endPairTask() {
    #if !os(macOS)
    guard pairTask != .invalid else { return }
    UIApplication.shared.endBackgroundTask(pairTask)
    pairTask = .invalid
    #endif
  }
  /// The host closing the card and a socket lost while asleep both give ASK_LATE.
  @MainActor func retryPair(_ failure: String) -> Bool {
    endPairTask()
    guard pairWasAway else { return false }
    pairWasAway = false
    if failure.isEmpty || failure == "No one typed the code on the computer in time. Try again." { return true } // English
    suspended = false  // Keep the answer, for instance a refusal.
    return false
  }
  /// Session.connect has already put the pairing in the Keychain.
  @MainActor func pairedWhileAway(_ computer: Computer?, _ pin: String?, _ name: String) -> Bool {
    pairWasAway = false
    code = ""
    guard suspended else { return false }
    if var paired = Self.latest(selected, computer) {
      paired.pinID = pin
      if !name.isEmpty { paired.name = name }
      selected = paired
      saveComputer?(paired)
    }
    return true
  }
  /// The code this device shows while it waits to be let in: type it on the computer.
  @Published var shownCode: String?
  /// The link whose connect shows it: the prompt's callback has no context.
  private static weak var asking: Link?
  #if os(macOS)
  static var pairingBusy: Bool { asking != nil }
  private var askingTurn = 0
  func beginDial(_ code: String) -> Bool {
    if code.isEmpty { return true }
    // Another connect on this worker starts only after its predecessor returned.
    guard Self.asking == nil || Self.asking === self && !desired else { return false }
    askingTurn = connects + 1
    Self.asking = self
    return true
  }
  @MainActor func finishedPairing(_ turn: Int) {
    guard Self.asking === self, askingTurn == turn else { return }
    Self.asking = nil
    sessions?.nextPair()
  }
  #endif
  @Published var status = ""
  @Published var active = false {
    didSet {
      if active != oldValue {
        keyboardChanged()
        #if os(macOS)
        if let sessions { MainActor.assumeIsolated { sessions.changed(self) } }
        #endif
      }
      #if !os(tvOS)
      if oldValue && !active { tellLocked(nil) }
      #endif
    }
  }
  @Published var finishingPair = false
  @Published var hud = T("Connecting…")
  struct Stats: Equatable {
    var rtt = 0.0, loss = 0.0, kbps = 0.0, fps = 0.0, path = ""
    // How the session feels: 2 all well, 1 rough (felt.rs in the core).
    var health: UInt8 = 2
  }
  // The mark: red when nothing arrives.
  var health: UInt8 { linkState == .reconnecting || linkState == .lost ? 0 : stats.health }
  @Published var stats = Stats()
  // Reconnecting freezes the last frame; after about 10 s the session is Lost.
  @Published var reconnecting: Date? { didSet { if (reconnecting == nil) != (oldValue == nil) { keyboardChanged() } } }
  @Published var lost = false {
    didSet {
      if lost != oldValue { keyboardChanged() }
      #if !os(tvOS)
      if lost { tellLocked(nil) }
      #endif
    }
  }
  // Another device took over the session: Lost offers Reconnect, no retry.
  @Published var takenOver = false
  // Final reasons (live_end): 2 Disconnect, 3 this device removed, 6 no
  // HEVC decoder. Like takenOver, Lost says why and nothing retries.
  @Published var endedWhy: Int32 = 0
  @Published var retryAsking = false
  /// The host is gone, but the sign-in screen answers.
  @Published var signedOut = false
  // The host said it is restarting (an install): keep dialling for 30 s.
  private var restarting: Date?
  // A Mac may take a full minute to start the host after sign-in.
  private var afterMacSignIn = false
  private static let busyFailure = "The computer is in use. End the other session first." // English
  private static let forgottenFailure = "The computer doesn’t recognize this device. Pair again to connect." // English
  /// Nothing answered, or the code was wrong: the pairing page says which.
  static let unreached = T("Couldn’t connect. Make sure the address is right and Laminar is open on that computer.")
  /// Another viewer has the host: offer Take over instead of retrying, so a
  /// glance at this device never takes the session by itself.
  @Published var busyElsewhere = false
  /// Busy, and this device's pairing is from before per-viewer ids: it
  /// cannot take over, so offer to pair again instead of a dead button.
  @Published var mustPair = false
  /// The computer doesn't know this device (its pairing was removed there,
  /// or never saved): offer pairing with a new code. The saved pairing is
  /// kept until a new one succeeds.
  @Published var forgotten = false
  /// Pair this computer again (Pair Again): the list opens its pairing.
  @Published var pairRequest: Computer?
  var lostAction: String {
    if away { return retryAsking ? T("Answer here") : selected?.greeterOnly == true ? T("Sign in") : T("Unlock here") }
    return mustPair || forgotten ? T("Pair again") : busyElsewhere ? T("Take over") : T("Reconnect")
  }
  var forgottenText: String {
    T("\(hostName) doesn’t recognize this device. Pair again to connect.")
  }
  /// The same words as `lost_text` in core/live/src/viewer.rs.
  /// Lost because nobody is signed in there.
  var away: Bool {
    #if os(tvOS)
    false
    #else
    signedOut && !takenOver && endedWhy == 0 && !busyElsewhere && !mustPair && !forgotten
    #endif
  }
  var lostText: String {
    #if !os(tvOS)
    if !loginWarning.isEmpty { return loginWarning }
    #endif
    if away { return selected?.greeterOnly == true ? T("Sign in from here to continue.") : T("No one is signed in. Sign in from here to continue.") }
    let s = Int(REDIAL_FOR_MS) / 1000
    if s == 60 { return T("Couldn’t reconnect to \(hostName) within a minute.") }
    return T("Couldn’t reconnect to \(hostName) within \(HistoryText.length(Double(s))).")
  }
  var busyText: String {
    mustPair
      ? T("\(hostName) is in use on another device. End the session on that device, then pair again here.")
      : T("Another device is using this computer. Take over to control it here.")
  }
  /// Why a session is over, in the same words on every viewer (`lost` in
  /// clients/windows/src/hud.rs, Main.kt on Android): the title and the line under it.
  var lostTitle: String {
    if retryAsking { return permissionNotice(.allowed) }
    if away && selected?.greeterOnly == true { return T("No one is signed in to \(hostName)") }
    if endedWhy == 6 {
      #if os(tvOS)
      return T("This Apple TV can’t play the video")
      #else
      return T("This device can’t play the video")
      #endif
    }
    return takenOver ? T("Another device took over") : endedWhy == 2 ? T("\(hostName) ended the session")
      : endedWhy == 3 || forgotten ? T("Removed from \(hostName)") : busyElsewhere ? T("\(hostName) is in use")
      : away ? T("\(hostName) is locked")
      : T("Lost connection to \(hostName)")
  }
  var lostNote: String {
    if retryAsking { return signedOut ? "" : T("Someone needs to respond at \(hostName).") }
    if endedWhy == 6 { return T("\(hostName) sends video that this device doesn’t support. Try another device.") }
    return takenOver ? T("Reconnect to use \(hostName) here again.") : endedWhy == 2 ? T("Reconnect to start a new session.")
      : endedWhy == 3 || forgotten ? T("Pair again to connect.") : busyElsewhere ? busyText : lostText
  }
  @MainActor func lostChosen() {
    #if !os(tvOS)
    if away { return showLocked() }
    #endif
    if mustPair { pairAgain() } else if forgotten { offerPairing() } else { reconnectNow() }
  }
  /// Open pairing for this computer, keeping the saved pairing: only a new
  /// pairing that succeeds replaces it.
  @MainActor func offerPairing() {
    guard let computer = selected else { return }
    disconnect()
    pairRequest = computer
  }
  /// Forget the old pairing and open pairing for this computer.
  @MainActor func pairAgain() {
    guard let computer = selected else { return }
    disconnect()
    worker.async { [self] in
      if account == computer.id {
        lock.withLock { session = nil }
        account = ""
      }
      _ = Session.forget(computer.id)
      DispatchQueue.main.async { self.pairRequest = computer }
    }
  }
  /// This viewer ended its last session with Leave (going to the background),
  /// so a busy host has another device: no grace is needed.
  var leftCleanly = false
  // The next connect is a person's own (start or Reconnect): it may take
  // the session from another device. Automatic reconnects never do.
  private(set) var person = false
  #if os(macOS)
  private var askedDrag = false  // on the worker
  #endif
  // Bandwidth cap in Mb/s for this session; 0 is automatic.
  @Published private(set) var limit = Bandwidth.standard
  @MainActor func setLimit(_ mbps: Int) {
    guard mbps != limit else { return }
    limit = mbps
    sessionChoice.limit = mbps
    if var computer = selected {
      computer.limit = mbps == Bandwidth.standard ? nil : mbps
      selected = computer
      saveComputer?(computer)
    }
    if active && desired && !suspended && reconnecting == nil {
      stop(drain: false, resizing: true)
      connect()
    }
  }
  /// The screen this session shows, and the choices the computer offers.
  @MainActor var screen: ConnectionChoice.Shown { selected?.settled(sessionChoice.shown) ?? sessionChoice.shown }
  @MainActor var screens: [ConnectionChoice.Shown] { beside == nil ? selected?.choices ?? [] : [] }
  /// Another screen, chosen in More: kept for the computer, and taken up by
  /// connecting again at once, as the bandwidth is.
  @MainActor func setScreen(_ shown: ConnectionChoice.Shown) {
    guard shown != screen else { return }
    sessionChoice.shown = shown
    if var computer = selected {
      var choice = computer.defaults
      choice.shown = shown
      computer.defaults = choice
      selected = computer
      saveComputer?(computer)
    }
    if active && desired && !suspended && reconnecting == nil {
      stop(drain: false, resizing: true)
      connect()
    }
  }
  var saveComputer: ((Computer) -> Void)?
  /// The computer a connect that began with `started` should save: the one
  /// selected now when it is the same computer, so what changed meanwhile
  /// (full screen, the window, bandwidth) is kept.
  nonisolated static func latest(_ now: Computer?, _ started: Computer?) -> Computer? {
    guard let started else { return nil }
    return now?.id == started.id ? now : started
  }
  var linkState: LinkState {
    lost ? .lost : reconnecting != nil ? .reconnecting : !active ? .connecting
      : stats.health < 2 ? .adapting : .streaming
  }
  var hostName: String { selected?.title ?? address }
  @MainActor func handshake(_ token: Int, pairing: Bool) {
    lockedScreens.newSession()
    reportLocked(nil)
    // Even a first refusal belongs on the stream page. On later dials keep
    // its surface (and the last picture) until the new session has one.
    guard !retryAsking else { return }
    revision = token
    reconnecting = nil
    lost = false
    finishingPair = !active && pairing
    active = true
  }
  @MainActor func pictureReady(_ token: Int, controls: Bool = false) {
    guard retryAsking else { return }
    revision = token
    endPrompt(resume: controls)
  }
  @MainActor private func endPrompt(resume: Bool = false) {
    guard retryAsking else { return }
    promptRetry?.cancel()
    promptRetry = nil
    retryAsking = false
    signedOut = false
    lost = false
    reconnecting = nil
    #if os(tvOS)
    lockedScreens.stop()
    #else
    if resume && lockedScreens.desk && LockedAccess.desk(selected) && LockedAccess.available(selected, prompt: true) {
      lockedScreens.attach(to: self)
    } else {
      lockedScreens.stopDesk()
    }
    loginWarning = ""
    #endif
  }
  @MainActor func refusedForPrompt(at now: Date) -> TimeInterval {
    if !retryAsking {
      reconnecting = now
      retryAsking = true
    }
    return TimeInterval(REDIAL_ASKING_MS) / 1000
  }
  @MainActor func answerPrompt() {
    guard retryAsking, signedOut, !lockedScreens.refused, let selected else { return }
    surface?.cancelInput()
    // Whether answered here, at the PC, or just closed, the same wait resumes.
    lockedScreens.done = nil
    lockedScreens.show(selected, at: answered, prompt: true, fromLost: true)
  }
  private var seeking = false
  private var promptRetry: Task<Void, Never>?
  @MainActor func waitForPrompt() {
    let now = Date(), turn = connects
    let next = ContinuousClock.now + .seconds(refusedForPrompt(at: now))
    let since = reconnecting
    func waiting() -> Bool {
      desired && !suspended && retryAsking && reconnecting == since
    }
    #if !os(tvOS)
    lockedScreens.onRefusal = { [weak self] in
      if self?.retryAsking == true { self?.signedOut = false }
    }
    if lockedScreens.open && lockedScreens.prompting { (signedOut, lost) = (true, true) }
    #endif
    // An answer can arrive during the next dial, especially over several routes.
    if !seeking, !signedOut, !lockedScreens.refused, let computer = selected, computer.windows == true,
      LockedAccess.route(computer, prompt: true) == .paired {
      seeking = true
      Task {
        defer { seeking = false }
        guard waiting(), await LockedAccess.answers(hosts: computer.bares(answered)), waiting(),
          !lockedScreens.refused, selected?.id == computer.id, selected?.pinID == computer.pinID,
          LockedAccess.route(computer, prompt: true) == .paired else { return }
        (signedOut, lost) = (true, true)
      }
    }
    promptRetry?.cancel()
    promptRetry = Task {
      try? await Task.sleep(until: next, clock: .continuous)
      guard !Task.isCancelled, waiting() else { return }
      if !lost, let since, Date().timeIntervalSince(since) >= TimeInterval(REDIAL_FOR_MS) / 1000 { lost = true }
      // Only the page itself pauses the dial. Keep the offer underneath it.
      for await open in lockedScreens.$open.values where !open {
        guard !Task.isCancelled, waiting(), connects == turn else { return }
        if lockedScreens.open { continue }
        promptRetry = nil
        connect()
        return
      }
    }
  }
  @MainActor func retry() {
    guard desired, !suspended else { return }
    #if !os(tvOS)
    if lockedScreens.open && lockedScreens.prompting {
      let turn = connects
      promptRetry?.cancel()
      promptRetry = Task {
        for await open in lockedScreens.$open.values where !open {
          guard !Task.isCancelled, connects == turn else { return }
          if lockedScreens.open { continue }
          retry()
          return
        }
      }
      return
    }
    #endif
    if reconnecting == nil { reconnecting = Date() }
    // The same patience on every viewer (REDIAL_FOR_MS in the core).
    let patience = max(afterMacSignIn ? 90 : 0, restarting.map { Date().timeIntervalSince($0) < 30 } == true ? 30 : 0,
                       TimeInterval(REDIAL_FOR_MS) / 1000)
    if Date().timeIntervalSince(reconnecting!) > patience {
      let onList = afterMacSignIn && !active
      afterMacSignIn = false
      if onList {
        reconnecting = nil
        desired = false
        status = Self.unreached
        return
      }
      lost = true
      return
    }
    #if !os(tvOS)
    if loginSeen == reconnecting {
      loginSeen = nil
      (signedOut, lost) = (true, true)
      return
    }
    seekLogin()
    #endif
    connect()
  }
  #if !os(tvOS)
  /// The try to reconnect during which its login window answered: nobody is signed in
  /// there any more, so dialing on for a minute is no use.
  private var loginSeen: Date?
  /// Beside the dial, which mustn't wait for it. Only at sign-in: a PC's door answers all the time,
  /// so it says nothing about a connection that broke off for a moment.
  @MainActor private func seekLogin() {
    guard active, !afterMacSignIn, !seeking, let computer = selected, computer.greeterOnly, let since = reconnecting else { return }
    let route = LockedAccess.route(computer)
    guard route == .paired else { return }
    seeking = true
    Task {
      let up = await LockedAccess.answers(hosts: computer.bares(answered))
      seeking = false
      if up && reconnecting == since && selected?.id == computer.id && selected?.pinID == computer.pinID { loginSeen = since }
    }
  }
  #endif
  var desired = false
  /// Since when the computer is being woken: nothing answered a person's connect, and
  /// it was sent the packet that does it. It is dialed on for a minute.
  @Published var waking: Date?
  /// The other computers paired here. One on its network can wake it from anywhere.
  private var others: [Computer] = []
  @MainActor func stopWaking() {
    waking = nil
    disconnect()
    status = ""
  }
  fileprivate var sessionChoice = ConnectionChoice()
  func start(_ computer: Computer, _ code: String, _ choice: ConnectionChoice, _ computers: Computers,
             _ size: Int, _ scale: Int, _ window: CGSize, _ screenDensity: CGFloat) {
    sessionChoice = choice
    limit = choice.limit
    selected = computer
    waking = nil
    afterMacSignIn = false
    signedOut = false
    #if !os(tvOS)
    loginWarning = ""
    #endif
    others = computers.saved.filter { $0.id != computer.id && $0.paired && $0.rendezvous.isEmpty }
    saveComputer = { computers.save($0) }
    didConnect = { [weak self] computer in
      var saved = computer
      saved.lastConnected = Date()
      #if os(macOS)
      self?.selected = saved
      #endif
      computers.save(saved)
    }
    address = computer.address
    candidates = computer.candidates
    announced = computer.announced
    alternate = computer.route
    stun = computer.stun
    rendezvous = computer.rendezvous
    self.code = code
    #if os(macOS)
    let fixed = choice.size
    #else
    let fixed = 0  // Phones and TVs follow core's rule (see fit.rs).
    #endif
    let size = fixed != 0 ? fixed : size
    let scale = fixed != 0 ? 1 : scale
    native = size == 0
    if !native {
      density = scale
      desktopWidth = size * scale
      desktopHeight = Resolution.height(size) * scale
    }
    resize(window, screenDensity)
    person = true
    connect()
  }
  #if os(macOS)
  // Only the first window saves the computer, whichever monitor's menu was used.
  private weak var first: Link?
  var primary: Link { first ?? self }
  @MainActor var fullScreenStyle: FullScreenStyle {
    if let computer = primary.selected { return computer.fullScreenStyle ?? .borderless }
    return primary.sessionChoice.fullScreenStyle
  }
  @MainActor func setFullScreenStyle(_ style: FullScreenStyle) {
    guard style != fullScreenStyle else { return }
    primary.sessionChoice.fullScreenStyle = style
    if var computer = primary.selected {
      computer.fullScreenStyle = style.saved
      primary.selected = computer
      primary.saveComputer?(computer)
    }
    FullPanel.choose(for: primary)
  }
  /// This window shows one more monitor of the computer another window streams from:
  /// a picture, mouse and keyboard, from a second host that ends with the first.
  private(set) var beside: String?
  private(set) var monitorName: String?
  /// The monitors that another window can show now, and those that one does.
  @Published var further: [Computer.Monitor] = []
  @Published var shownBeside: Set<String> = []
  @MainActor func start(_ monitor: Computer.Monitor, beside first: Link, _ window: CGSize, _ density: CGFloat) {
    self.first = first
    code = ""
    beside = monitor.id
    monitorName = monitor.name
    sessionChoice = first.sessionChoice
    sessionChoice.shown = .init(screen: .host, monitor: monitor.id)
    sessionChoice.mute = false  // the first session has the computer's sound
    sessionChoice.startIn = ""
    limit = first.limit
    selected = first.selected
    // The address that the first one reached.
    address = first.answered ?? first.address
    candidates = []
    announced = nil
    native = true
    resize(window, density)
    person = true
    connect()
  }
  #else
  let beside: String? = nil
  #endif
  /// Counts the connects. They run one after another, so an earlier one can still be waiting for its answer.
  private(set) var connects = 0
  func connect() {
    #if UI_TEST
    if selected?.id == "locked-test-prompt" { connects += 1; return }
    #endif
    #if FULL_SCREEN_TEST
    connects += 1
    return // The window without a computer: FullScreenTests.swift.
    #endif
    #if os(macOS)
    guard beginDial(code) else { return }
    #endif
    watchNetworks()
    dialled = Date()
    connects += 1
    let turn = connects
    // A person's own connect stays theirs until one succeeds.
    let takeover = person
    lock.withLock { closing = false }
    live_hurry()  // an earlier session's close stops waiting for its host
    desired = true
    shownCode = nil
    #if !os(macOS)
    pairWasAway = false
    Self.asking = self
    #endif
    if waking == nil && !retryAsking { status = T("Connecting…") }
    let (waking, others, afterMacSignIn) = (waking, others, afterMacSignIn)
    let computer = selected
    let choice = sessionChoice
    let maxBps = UInt32(clamping: limit) * 1_000_000
    let host = computer?.id ?? Computer.endpoint(address)
    // Keep the keychain account and pin when routing over the tailnet.
    let via = rendezvous.isEmpty ? alternate : ""
    let unproven = announced.map(Computer.endpoint)
    let routes = via.isEmpty ? (candidates.isEmpty ? [address] : candidates).map(Computer.endpoint)
      : [Computer.endpoint(via)]
    let secret = code
    let own = viewerName
    let meeting = rendezvous
    let hostID = address
    let server = stun
    let w = width
    let h = height
    let factor = density
    let hz = Int32(clamping: gameHz)
    let beside = beside
    #if os(macOS)
    let rows = FrameRows.folder(host, beside.map { "beside-" + $0 } ?? "main-" + choice.shown.monitor)
    #endif
    let afterPrompt = retryAsking
    worker.async { [self] in
      self.promptDial = afterPrompt
      let adopted = self.ready
      self.ready = nil
      if let adopted { self.session = adopted }
      func prompt(_ made: Session) {
        live_pairing(made.handle, { event, text, _ in
          let text = String(cString: text!)
          if event == 5 || event == 0 {
            #if FIXTURE
            // For --code new, which has no pairing sheet.
            if event == 5 { FileHandle.standardError.write(Data("code,\(text)\n".utf8)) }
            #endif
            DispatchQueue.main.async { Link.asking?.shownCode = event == 5 ? text : nil }
          }
          return 1
        }, 0)
      }
      func create(keep: Bool) -> Session {
        let made = Session(host: false, account: host, keep: keep)
        #if !os(macOS)
        prompt(made)
        #endif
        try? FileManager.default.createDirectory(at: viewerDirectory, withIntermediateDirectories: true)
        _ = live_reports(made.handle, viewerDirectory.path)
        #if !os(tvOS)
        #if FIXTURE
        // Never the owner's clipboard in a test. A simulator's own is the Mac's.
        if beside == nil, let name = argument("--pasteboard") { _ = live_clipboard(made.handle, name) }
        #if os(iOS)
        // --copied FILE: copies what is in it now, a PNG or text, and again after `notifyutil -p laminar.copy`.
        if let file = argument("--copied"), let name = argument("--pasteboard"), Self.copies == 0 {
          notify_register_dispatch("laminar.copy", &Self.copies, .main) { _ in
            let data = FileManager.default.contents(atPath: file) ?? Data(), png = UIImage(data: data) != nil
            UIPasteboard(name: .init(name), create: true)?.setData(data, forPasteboardType: png ? "public.png" : "public.utf8-plain-text")
          }
        }
        #endif
        #else
        #if os(macOS)
        if beside == nil { _ = live_clipboard_window(made.handle, self.clipboardWindow) }
        #else
        if beside == nil { _ = live_clipboard(made.handle, nil) }
        #endif
        #endif
        #if os(macOS)
        if beside == nil { live_can_drag(made.handle) }
        #endif
        #endif
        return made
      }
      if self.session == nil || self.account != host {
        self.account = host
        self.session = create(keep: beside != nil)
      }
      let s = self.session!
      #if os(macOS)
      if !secret.isEmpty { prompt(s) }
      #endif
      func prepare(_ s: Session, takeover: Bool) {
      _ = live_set_computer(s.handle, own)
      #if !os(tvOS)
      // On every dial: the first one can be what tells that it is a PC.
      if computer?.paired != true || computer?.windows == true { LockedAccess.offer(host, to: s.handle) }
      #endif
      var adapter = Adapter()
      adapter.poll = { ctx, live in
        Unmanaged<Controllers>.fromOpaque(ctx!).takeUnretainedValue().poll(live!)
      }
      #if os(macOS)
      _ = live_rows(s.handle, rows.path)
      #elseif os(iOS)
      // On tvOS a menu can still be open across a fresh dial.
      self.controllers.paused = false
      #endif
      live_adapter(s.handle, adapter)
      _ = live_game(s.handle, hz)
      _ = live_takeover(s.handle, takeover ? 1 : 0)
      #if !os(macOS)
      // The desktop goes in points; a host that can draws it at 2x for this
      // Retina screen (Hello.prefer_scale), any other at 1x.
      _ = live_desktop_scale(s.handle, self.native && self.screenScale >= 2 ? 2 : 1)
      #endif
      live_max_bps(s.handle, maxBps)
      choice.apply(to: s.handle, settings: &s.settings)
      s.settings.scale = UInt32(factor)
      s.settings.width = UInt32(w)
      s.settings.height = UInt32(h)
      }
      // A fresh-only dial beside a later session: set up like this one,
      // with its pairings (the keychain is left as it is), dialing nobody.
      self.freshDial = {
        let made = create(keep: true)
        if let running = self.session { made.settings = running.settings }
        prepare(made, takeover: false)
        live_fresh(made.handle, 1)
        return made
      }
      if adopted == nil { prepare(s, takeover: takeover) }
      // Each address in turn until one answers; the pin decides whether
      // it's the computer that was paired. A busy or forgetful answer from
      // a known address is the computer itself, so stop there; from the
      // announced one it proves nothing (anyone can say it), so go on.
      var connected = adopted != nil
      var tried = self.freshRoute
      for route in meeting.isEmpty ? routes : [hostID] where adopted == nil {
        tried = route
        // Cancelled before the computer was asked: no card appears there.
        #if os(macOS)
        if secret == newCode && self.lock.withLock({ self.closing }) { break }
        #else
        if secret == newCode && DispatchQueue.main.sync(execute: { !self.desired || self.connects != turn }) { return }
        #endif
        let began = CACurrentMediaTime()
        connected = (via.isEmpty || s.paired) && s.connect(Self.dial(route, beside, s), code: secret, stun: server, rendezvous: meeting)
        #if FIXTURE
        FileHandle.standardError.write(Data(
          "address,\(route),\(Int((CACurrentMediaTime() - began) * 1000)) ms,\(connected ? "connected" : s.path)\n".utf8))
        #else
        _ = began
        #endif
        if connected || !meeting.isEmpty { break }
        #if !os(macOS)
        // A pairing answer (including a refusal) settles all the addresses.
        if secret == newCode && !s.path.isEmpty { break }
        #endif
        if route != unproven && (s.path == Self.busyFailure || s.path == Self.forgottenFailure) { break }
      }
      #if os(macOS)
      if !secret.isEmpty {
        live_pairing(s.handle, nil, 0)
        DispatchQueue.main.async { self.finishedPairing(turn) }
      }
      #endif
      let reached = tried
      if connected && adopted == nil {
        self.freshRoute = reached
        self.freshConnect = { $0.connect(Self.dial(reached, beside, $0), code: "", stun: server, rendezvous: meeting) }
      }
      // This session is on the network in use now.
      if connected { self.lock.withLock { self.networkMoved = false } }
      guard connected else {
        let failure = s.refused ? T("Can’t show that monitor right now.") : s.path
        let refused = s.refused
        s.refused = false
        let legacy = s.legacy
        // Automatic redials wake nothing: a computer that went to sleep may stay so.
        let woken = !afterMacSignIn && takeover && beside == nil && waking == nil && meeting.isEmpty && s.paired && live_wake(s.handle, &s.settings, nil, nil) == 1
        if woken {
          for other in others {
            if var by = other.pairing() { _ = live_wake(s.handle, &s.settings, other.destination, &by) }
          }
        }
        DispatchQueue.main.async {
          // One that End session left behind says nothing about the connect after it.
          guard self.desired, self.connects == turn, self.waking == waking else { return }
          #if !os(macOS)
          if secret == newCode && self.retryPair(failure) {
            if !self.suspended { self.connect() }
            return
          }
          #endif
          if self.retryAsking {
            guard !self.suspended else { return }
            self.endPrompt()
            self.reconnecting = Date()
          }
          // The first window's session is over, or the monitor is gone.
          if refused { self.reconnecting = nil }
          // A busy answer always ends in Take over, never in core's text.
          // Busy past the grace (BUSY_GRACE in core: longer than the host's
          // 3 s silence limit) means another device has the host. Before
          // that it may be this viewer's own dropped session, or a session
          // still starting that a person's own dial must wait for: retry.
          // After Leave (the app went to the background) there is no
          // session of ours left to wait for: offer it at once.
          if failure == Self.forgottenFailure {
            self.waking = nil
            self.offerPairingAfterForgotten()
            return
          }
          if failure == Self.busyFailure {
            if self.reconnecting == nil { self.reconnecting = Date() }
            if self.leftCleanly || Date().timeIntervalSince(self.reconnecting!) >= 5 {
              self.waking = nil
              self.offerTakeover(legacy: legacy)
              return
            }
          }
          if woken && self.reconnecting == nil { self.waking = Date() }
          if let since = self.waking, Date().timeIntervalSince(since) < 60 {
            self.status = T("Waking \(self.hostName)… This may take a minute.")
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
              if self.waking == since && self.desired && !self.suspended { self.connect() }
            }
            return
          }
          self.waking = nil
          if let since = self.reconnecting {
            DispatchQueue.main.asyncAfter(deadline: .now() + TimeInterval(REDIAL_MS) / 1000) {
              if self.reconnecting == since { self.retry() }
            }
            return
          }
          self.desired = false
          self.active = false
          self.shownCode = nil
          self.status = failure.isEmpty ? Self.unreached : said(failure)
        }
        return
      }
      let authenticatedName = String(cString: live_computer(s.handle))
      let pinID = s.discoveryID
      #if !os(macOS)
      if secret == newCode && DispatchQueue.main.sync(execute: {
        guard self.desired, self.connects == turn else { return true }
        return self.pairedWhileAway(computer, pinID, authenticatedName)
      }) {
        live_away(s.handle)
        live_close(s.handle)
        DispatchQueue.main.async { if self.connects == turn { self.endPairTask() } }
        return
      }
      #endif
      DispatchQueue.main.async {
        self.person = false
        self.waking = nil
        self.leftCleanly = false
      }
      let windows = live_windows(s.handle) != 0
      let mac = live_mac(s.handle) != 0
      let screens = Int(live_screens(s.handle, -1))
      var offer = [CChar](repeating: 0, count: 4096)
      live_launchers(s.handle, &offer, offer.count)
      let launchers = try? JSONDecoder().decode([[String]].self, from: Data(String(cString: offer).utf8))
      live_monitor_list(s.handle, &offer, offer.count)
      let monitors = try? JSONDecoder().decode([Computer.Monitor].self, from: Data(String(cString: offer).utf8))
      live_further(s.handle, &offer, offer.count)
      let further = try? JSONDecoder().decode([Computer.Monitor].self, from: Data(String(cString: offer).utf8))
      let screenFailed = live_screen_failed(s.handle) != 0
      let width = Int(s.settings.width)
      let height = Int(s.settings.height)
      let phoneSession = s.settings.phone_session != 0
      let fixed = s.settings.mirror != 0
      let negotiatedHz = Int(live_game(s.handle, -1))
      let physical = live_physical_keys(s.handle)
      #if FIXTURE && targetEnvironment(simulator)
        if CommandLine.arguments.contains("--mirror-test"), let name = argument("--quality") {
          let path = URL.documentsDirectory.appendingPathComponent(name).path
          precondition(live_quality(s.handle, path) > 0)
        }
      #endif
      #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
      let flight = Flight(self.worker)
      #if os(macOS)
      if flight.logs, !FileManager.default.fileExists(atPath: viewerDirectory.appendingPathComponent("logs-off").path),
        let file = try? FileHandle(forWritingTo: rows.appendingPathComponent("frames.csv")), (try? file.seekToEnd()) != nil {
        flight.outbox = file
      }
      #endif
      self.flight = flight
      _ = live_frames(s.handle, viewerDirectory.path)
      #endif
      live_metal(s.handle)
      self.base = Array(repeating: 0, count: width*height*4)
      self.movie = self.base
      self.lock.withLock {
        self.run += 1
        self.newest = nil
        self.shape = nil
        self.shapeVersion = 0
        self.state = Sample()
        self.pumping = true
      }
      let token = self.run
      let timer = DispatchSource.makeTimerSource(queue: self.worker)
      timer.setEventHandler { [weak self] in self?.pump(token) }
      self.timer = timer
      timer.resume()
      DispatchQueue.main.async {
        // A stream window may close while live_open is still on the worker.
        guard self.desired else { return }
        #if os(macOS)
        guard self.connects == turn else { return }
        #else
        if secret == newCode && (self.suspended || self.connects != turn) { return }
        #endif
        self.restarting = nil
        self.afterMacSignIn = false
        #if !os(tvOS)
        if !self.retryAsking { self.signedOut = false; self.loginWarning = "" }
        if mac { self.lockedScreens.stop() }
        #endif
        #if os(iOS) || os(tvOS)
        self.watchMouseOnce()
        #endif
        // Sound plays here unless it was turned off for this computer, after
        // a reconnect too (the session's end switched it off).
        self.audio.listen = beside == nil && Link.soundHere(self.selected?.id ?? host)
        #if os(macOS)
        self.further = beside == nil ? further ?? [] : []
        #endif
        self.audio.begin()
        // What was saved while connecting (full screen, window frame,
        // bandwidth) is kept: start from the computer as it is now, not as
        // it was when this connect began. A resize reconnects, so entering
        // full screen used to be undone here.
        if beside == nil, var paired = Link.latest(self.selected, computer) {
          // Keep the paired address; remember this one as another that works.
          if meeting.isEmpty, via.isEmpty, Computer.endpoint(paired.address) != reached {
            var list = paired.worked ?? []
            if !list.map(Computer.endpoint).contains(reached) { list.append(reached) }
            paired.worked = Array(list.suffix(4))
          }
          self.answered = reached
          paired.pinID = pinID
          paired.windows = windows
          paired.mac = mac
          paired.screens = screens
          paired.launchers = paired.startable(launchers)
          paired.monitors = monitors
          if !authenticatedName.isEmpty { paired.name = authenticatedName }
          self.selected = paired
          self.didConnect?(paired)
        }
        // The host offers a display of its own for this device but couldn't
        // make one this time. Said once the stream is up, so it's seen.
        #if !os(tvOS)
        if screenFailed {
          DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
            guard !self.retryAsking else { return }
            self.dictation.notice.send(mac ? T("Couldn’t set up a display for this device. Showing the Mac’s screen.") : T("Couldn’t set up a display for this device. Showing \(self.hostName)’s screen."))
          }
        }
        #endif
        // Keep pointer sequence numbers rising across sessions. A gesture
        // queued during the handshake must not outrank every later ack.
        self.inputBase = self.pointerInput
        self.prediction = nil
        self.streamWidth = width
        self.streamHeight = height
        self.phoneSession = phoneSession
        self.mirror = fixed
        self.gameHz = negotiatedHz
        self.physicalKeys = physical
        self.controlling = false
        self.takesCopies = false
        self.reportAdmin(false, at: 0)
        self.consumeModifiers(clearAll: true)
        self.remoteWindows = windows
        self.remoteMac = mac
        #if FIXTURE && targetEnvironment(simulator)
        // The made-up desktop runs on this Mac and plays a PC for the test of a keyboard's keys.
        if CommandLine.arguments.contains("--as-pc") { (self.remoteMac, self.remoteWindows) = (false, true) }
        #endif
        self.commandCtrl = Link.commandCtrl(self.selected?.id ?? host)
        self.own = OwnBar.of(
          self.selected?.id ?? host, mac: mac, windows: windows, steam: self.sessionChoice.startIn == "steam")
        self.zoomed = false
        #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
        self.shown = flight
        #endif
        self.handshake(token, pairing: !secret.isEmpty && computer != nil)
        #if FIXTURE && targetEnvironment(simulator)
          if CommandLine.arguments.contains("--takeover-test") {
            FileHandle.standardError.write(Data("takeover-test streaming\n".utf8))
          }
        #endif
        if !self.suspended && self.desired { self.keepAwake() }
        self.status = ""
        self.code = ""
        self.shownCode = nil
        // Hinge geometry can arrive during the blocking pairing exchange.
        // Apply a change missed before the first active layout callback.
        if !fixed && (self.width != w || self.height != h) {
          let latest = self.windowSize
          self.width = w
          self.height = h
          self.resize(latest, self.screenScale)
        }
      }
      self.pump(self.run)
    }
  }
  private func show(copying text: String) {
    guard text != copyingNow else { return }
    copyingNow = text
    DispatchQueue.main.async { self.copying = text }
  }
  func stopCopying() {
    worker.async { if self.pumping, let s = self.session { live_copying_stop(s.handle) } }
  }
  #if os(iOS)
  // The computer reads them when somebody pastes, long after iOS took back the
  // right to. So a copy waits here, until the next but one is sent.
  /// The computer pastes them, if it is still `to`: what was chosen for one never goes to another.
  func send(files: [URL], to: String?) {
    DispatchQueue.global(qos: .userInitiated).async {
      let disk = FileManager.default
      let all = disk.temporaryDirectory.appendingPathComponent("sent")
      let old = ((try? disk.contentsOfDirectory(atPath: all.path)) ?? []).sorted()
      for name in old.dropLast() { try? disk.removeItem(at: all.appendingPathComponent(name)) }
      let here = all.appendingPathComponent(String(Int(Date().timeIntervalSince1970 * 1000)))
      do {
        let copies = try files.enumerated().map { n, file in
          let open = file.startAccessingSecurityScopedResource()
          defer { if open { file.stopAccessingSecurityScopedResource() } }
          // Two of the same name each have a folder.
          let folder = here.appendingPathComponent(String(n))
          try disk.createDirectory(at: folder, withIntermediateDirectories: true)
          let copy = folder.appendingPathComponent(file.lastPathComponent)
          try disk.copyItem(at: file, to: copy)
          return copy.path
        }
        // A session that is just being dialled again is back in a moment.
        var sent = false
        for _ in 0..<60 where !sent {
          sent = DispatchQueue.main.sync {
            guard self.active, self.controlling, self.selected?.id == to else { return false }
            let paths = copies.map { UnsafePointer(strdup($0)) }
            defer { paths.forEach { free(UnsafeMutablePointer(mutating: $0)) } }
            return live_files(paths, paths.count)
          }
          if !sent { usleep(250_000) }
        }
        // Whether the program there took them, nobody can tell.
        DispatchQueue.main.async { self.copyNotice.send(sent ? T("Sent and ready to paste") : T("Couldn’t send. Try again.")) }
      } catch {
        try? disk.removeItem(at: here)
        DispatchQueue.main.async { self.copyNotice.send(T("Couldn’t prepare the files. Try again.")) }
      }
    }
  }
  /// Keys that paste on the computer, while what was copied here is the newest:
  /// then it goes there first. Not in a game, which may use them for something
  /// else. On a keyboard Command V always pastes, also for Windows and Linux.
  func pastes(_ modifiers: UInt16, keyboard: Bool) -> Bool {
    guard controlling && !macLocked && gameHz == 0 && behind == nil else { return false }
    return keyboard && modifiers == 1 && !remoteMac || modifiers == (remoteMac ? 1 : 4) && takesCopies && live_newer()
  }
  /// Not by the system's own Paste, so iOS may ask, once for each copy.
  func pasteNewest() {
    var board: UIPasteboard? = .general
    #if FIXTURE
    if let name = argument("--pasteboard") { board = UIPasteboard(name: .init(name), create: true) }
    #endif
    paste(takesCopies && live_newer() ? board?.itemProviders ?? [] : [])
  }
  // An image goes upright and with at most 16 million pixels, which always
  // fits (IMAGE_LIMIT in the core). What can't be had, or was refused, leaves
  // the computer to paste what it has.
  func paste(_ copied: [NSItemProvider]) {
    guard behind == nil else { return }
    keys?.letGo()
    behind = []
    asked = false
    self.turn += 1
    let turn = self.turn, to = selected?.id
    behindFor = to
    let give = { [self] (text: String?, png: Data?) in
      let work = { [self] in
        if let png {
          png.withUnsafeBytes { live_paste(nil, $0.bindMemory(to: UInt8.self).baseAddress, png.count) }
        } else {
          live_paste(text, nil, 0)
        }
        if text == nil && png == nil, self.pumping, let s = self.session {
          _ = live_combo(s.handle, [self.remoteMac ? 227 : 224, 25], 2)
        }
        there(turn)
      }
      // Only on the computer it was meant for, and not after what was typed since.
      DispatchQueue.main.async { if self.active && self.selected?.id == to && turn == self.turn && self.behind != nil { self.worker.async(execute: work) } else { self.typeOn(turn) } }
    }
    if let item = copied.first(where: { $0.canLoadObject(ofClass: String.self) }) {
      _ = item.loadObject(ofClass: String.self) { text, _ in give(text, nil) }
    } else if let item = copied.first(where: { $0.canLoadObject(ofClass: UIImage.self) }) {
      item.loadObject(ofClass: UIImage.self) { image, _ in give(nil, (image as? UIImage)?.toPaste()) }
    } else {
      give(nil, nil)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { if !self.asked { self.typeOn(turn) } }
  }
  /// Types on once the computer has what it pastes, and had a moment to put it
  /// on its clipboard.
  private func there(_ turn: Int) {
    let on = live_pasting()
    DispatchQueue.main.asyncAfter(deadline: .now() + (on ? 0.02 : 0.1)) {
      guard turn == self.turn, self.behind != nil else { return }
      if on { self.there(turn) } else { self.typeOn(turn) }
    }
  }
  /// Keys pressed right after a paste, which must not overtake it. What was
  /// typed while iOS asked wasn't meant for the computer, and none of it is
  /// for another one.
  private func typeOn(_ turn: Int) {
    guard turn == self.turn, let typed = behind else { return }
    behind = nil
    if asked || selected?.id != behindFor { keysUp() } else { typed.forEach { worker.async(execute: $0) } }
  }
  /// The app is in front again, so iOS's question has its answer. The copy may
  /// still take long, or never come.
  func back() {
    let turn = self.turn
    if asked { DispatchQueue.main.asyncAfter(deadline: .now() + 3) { self.typeOn(turn) } }
  }
  // Each photo comes as a file, from iCloud where it isn't on this device.
  func send(photos: [PhotosPickerItem], to: String?) {
    let n = photos.count
    copyNotice.send(N(n, "Sending photo…", "Sending \(n) photos…"))
    Task {
      try? FileManager.default.removeItem(at: PhotoFile.folder)  // what was chosen last
      var files: [URL] = []
      for photo in photos {
        if let file = try? await photo.loadTransferable(type: PhotoFile.self) { files.append(file.url) }
      }
      if files.count == n { send(files: files, to: to) } else { copyNotice.send(T("Couldn’t read the photos. Try again.")) }
    }
  }
  // Into Laminar's folder in the Files app.
  func saveFiles() {
    guard let id = offered?.id else { return }
    offered = nil
    DispatchQueue.global(qos: .userInitiated).async {
      let folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
      let saved = live_save_files(id, folder.path) >= 0
      DispatchQueue.main.async { self.copyNotice.send(saved ? T("Saved to the Laminar folder in Files") : T("Couldn’t save the files. Copy them again on the computer.")) }
    }
  }
  #endif
  func pump(_ token: Int) {
    guard token == run, pumping, let session else { return }
    session.checkLogin()
    var rc = live_step(session.handle)
    // Silent for 15 s, or back from a long outage with control stuck: dial
    // again without Leave, so the host keeps its display (the same rule as
    // every viewer, live_redial_due in the core).
    let moved = lock.withLock { networkMoved }
    if rc >= 0 && (live_redial_due(session.handle) == 1
      || (moved && live_silent_ms(session.handle) >= Self.movedSilentMs)) {
      #if FIXTURE
      FileHandle.standardError.write(Data(
        "redial,\(Int(Date().timeIntervalSince1970 * 1000)),silent \(live_silent_ms(session.handle)) ms,moved \(moved)\n".utf8))
      #endif
      live_abandon(session.handle)
      rc = -1
    }
    // A host that may have restarted: a fresh-only dial beside this session,
    // one at a time, each holding up the next for FRESH_DIAL_FOR_MS at most.
    if rc >= 0 && !promptDial && ready == nil && live_fresh_due(session.handle) == 1 {
      let now = CACurrentMediaTime()
      if now >= freshAt + TimeInterval(REDIAL_MS) / 1000
        && (freshDials == 0 || (freshDials == 1 && now >= freshAt + TimeInterval(FRESH_DIAL_FOR_MS) / 1000)) {
        dialFresh(beside: session)
      }
    }
    // The fresh dial connected: this session ends without Leave, and
    // connect() takes the new one (the host has no other).
    if rc >= 0 && ready != nil {
      live_abandon(session.handle)
      rc = -1
    }
    if rc > 0 {
      #if os(macOS)
      if askedDrag, let files = DraggedOut(session.handle) {
        askedDrag = false
        DispatchQueue.main.async { self.surface?.drag(files) }
      }
      #endif
      #if os(tvOS)
      // A Mac with no virtual controller still takes desktop input.
      controllers.poll(session.handle, link: self)
      #else
      live_poll_controllers(session.handle, Unmanaged.passUnretained(controllers).toOpaque())
      #endif
      audio.pump(session.handle)
      let now = CACurrentMediaTime()
      if beside == nil && now > copyingAt + 0.25 {
        copyingAt = now
        var text = [CChar](repeating: 0, count: 256)
        live_copying(session.handle, &text)
        show(copying: String(cString: text))
        #if os(iOS)
        let id = live_offered(session.handle, &text)
        if id != offeredNow {
          offeredNow = id
          let said = String(cString: text)
          DispatchQueue.main.async { self.offered = id == 0 ? nil : (id, said) }
        }
        #endif
      }
      if readable == nil {
        let fd = live_read_fd(session.handle)
        if fd >= 0 {
          let source = DispatchSource.makeReadSource(fileDescriptor: fd, queue: worker)
          source.setEventHandler { [weak self] in self?.pump(token) }
          source.setCancelHandler { close(fd) }
          readable = source
          source.resume()
        }
      }
      var meta = Sprite(), sample = Sample()
      let sprite = live_sprite(session.handle, &meta, &cursor) > 0
      let changed = live_layers(session.handle, &base, &movie, &sample) > 0
      // A full-screen prompt can cover Surface and pause its display link.
      if (sample.locked == 1 && state.locked != 1) || (sample.controlling == 0 && state.controlling != 0) {
        if let attached { detachLocked(attached) }
        DispatchQueue.main.async {
          if self.revision == token { self.lockedScreens.stopDesk() }
        }
      }
      var picture: Picture?
      if changed {
        let pixel = sample.movie_width == 0 ? nil : live_picture(session.handle).map {
          Unmanaged<CVPixelBuffer>.fromOpaque($0).takeRetainedValue()
        }
        picture = Picture(sample: sample, surface: pixel, base: sample.opaque_movie == 0 || pixel == nil ? base : [],
                          movie: pixel == nil ? movie : [])
      }
      let path = session.path
      #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
      flight?.sample(sample, path)
      #endif
      lock.withLock {
        state = sample
        currentPath = session.settings.relay == 1 ? "test relay" : path
        if sprite {
          shape = (meta, Array(cursor.prefix(Int(meta.width * meta.height * 4))), live_touch_scale(session.handle))
          shapeVersion += 1
        }
        if let picture { newest = picture }
        #if FIXTURE
        if changed, let start = gapStart {
          gapStart = nil
          FileHandle.standardError.write(Data(
            "gap,\(Int((CACurrentMediaTime() - start) * 1000)),\(sample.movie_width)x\(sample.movie_height)\n".utf8))
        }
        #endif
      }
      if changed {
        promptDial = false
        let controls = sample.controlling != 0 && sample.locked != 1
        let posted = DispatchTime.now().uptimeNanoseconds
        DispatchQueue.main.async { [weak self] in
          guard let self else { return }
          let late = DispatchTime.now().uptimeNanoseconds &- posted
          self.lock.withLock { self.mainLate = max(self.mainLate, late) }
          if self.retryAsking && self.lock.withLock({ self.pumping && self.run == token }) {
            self.pictureReady(token, controls: controls)
          }
          #if os(iOS)
          if self.revision == token && self.pictureRevision != token { self.pictureRevision = token }
          #endif
          self.surface?.drawReadyFrame()
        }
      }
      let late = lock.withLock { () -> UInt64 in
        defer { mainLate = 0 }
        return mainLate
      }
      if late > 0 { live_main_late(session.handle, late) }
    }
    if rc < 0 {
      // Once: what still waits on the socket would call this again until
      // stop() gets here, and each time would close the next session.
      lock.withLock { pumping = false }
      readable?.cancel()
      readable = nil
      timer?.cancel()
      timer = nil
      show(copying: "")
      #if os(iOS)
      offeredNow = 0
      DispatchQueue.main.async { self.offered = nil }
      #endif
      #if FIXTURE
      FileHandle.standardError.write(Data("ended,\(Int(Date().timeIntervalSince1970 * 1000)),\(session.path)\n".utf8))
      #endif
      let taken = session.path == "Another device took over this session." // English
      let why = live_end(session.handle, -1)
      let switching = ready != nil
      if !switching { endFresh() }
      DispatchQueue.main.async {
        self.stop(drain: false, switching: switching)
        self.leftCleanly = false
        if self.retryAsking && self.suspended { return }
        if why != 5 { self.endPrompt() }
        if taken || why == 2 || why == 3 || why == 6 {
          self.worker.async { self.endFresh() }
          if why == 6 { self.desired = false }
          self.person = false
          self.takenOver = taken
          self.endedWhy = taken ? 0 : why
          self.forgotten = why == 3
          self.lost = true
          return
        }
        if why == 4 { self.restarting = Date() }
        guard self.desired, !self.suspended, self.active else {
          self.worker.async { self.endFresh() }
          self.desired = false
          self.active = false
          self.status = T("Disconnected")
          return
        }
        if why == 5 { self.waitForPrompt() } else { self.retry() }
      }
      return
    }
    // Socket readiness drives decode. Keep one deadline for ACKs, consent,
    // controller/audio service and the coalesced motion tail.
    let wait = rc == 0 ? 1_000_000 : Int(live_wait_ns(session.handle))
    timer?.schedule(deadline: .now() + .nanoseconds(wait), leeway: .microseconds(50))
  }
  /// The screen stays on during a session.
  private var awake = false
  @MainActor private func keepAwake() {
    #if !os(macOS)
    UIApplication.shared.isIdleTimerDisabled = true
    #endif
    awake = true
  }
  /// Another device has the host. On the stream page Lost offers Take over;
  /// on the list (no session was showing) the status line offers it.
  @MainActor private func offerPairingAfterForgotten() {
    reconnecting = nil
    person = false
    forgotten = true
    endedWhy = 3
    if active {
      lost = true
    } else {
      desired = false
      status = ""
    }
  }
  @MainActor private func offerTakeover(legacy: Bool) {
    leftCleanly = false
    reconnecting = nil
    person = false
    busyElsewhere = true
    mustPair = legacy
    if active {
      lost = true
    } else {
      desired = false
      status = ""
    }
    #if FIXTURE && targetEnvironment(simulator)
      takeoverOffered?(active)
    #endif
  }
  #if FIXTURE && targetEnvironment(simulator)
    var takeoverOffered: ((Bool) -> Void)?
  #endif
  /// Back from the background. Only a session that was showing a moment
  /// ago comes back as an automatic reconnect, which never takes the host
  /// by itself. An attempt that never got the session stays the person's
  /// own and takes over; a Take over still on offer stays an offer.
  @MainActor func resume(wasShowing: Bool) {
    suspended = false
    endPairTask()
    if pairWasAway { return }
    if endedWhy == 6 { return }
    if retryAsking {
      waitForPrompt()
      return
    }
    if !wasShowing && !lost && !busyElsewhere { person = true }
    connect()
  }
  /// Launched with an address: as much a person's own connect as a tap.
  @MainActor func connectAsPerson() {
    person = true
    connect()
  }
  @MainActor func reconnectNow() {
    if retryAsking {
      if lockedScreens.refused { lockedScreens.says = "" }
      guard promptRetry != nil, !lockedScreens.open, desired, !suspended else { return }
      promptRetry?.cancel()
      promptRetry = nil
      connect()
      return
    }
    signedOut = false
    lost = false
    takenOver = false
    endedWhy = 0
    busyElsewhere = false
    mustPair = false
    forgotten = false
    person = true
    reconnecting = Date()
    desired = true
    connect()
  }
  /// The person gave up on the code this device shows. The connect may only
  /// be starting on the worker, and misses the first call then.
  private func stopAsking() {
    code = ""
    #if os(macOS)
    guard Self.asking === self else { return }
    let turn = connects
    #endif
    live_stop_asking()
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
      #if os(macOS)
      guard Self.asking === self, self.connects == turn else { return }
      #endif
      if !self.desired { live_stop_asking() }
    }
  }
  // The host keeps a resumable session either way for now.
  /// Timing log: when a picture was given to the display and when it was seen.
  func seen(_ generation: UInt32, _ submitted: UInt64, _ shown: UInt64) {
    worker.async { if let s = self.session { live_shown(s.handle, generation, submitted, shown) } }
  }
  func disconnect() {
    #if os(macOS)
    pendingResize?.cancel()
    #else
    MainActor.assumeIsolated { endPairTask() }
    pairWasAway = false
    suspended = false
    #endif
    if code == newCode && desired && !active { stopAsking() }
    desired = false
    status = ""
    shownCode = nil
    reconnecting = nil
    promptRetry?.cancel()
    promptRetry = nil
    retryAsking = false
    lost = false
    takenOver = false
    endedWhy = 0
    restarting = nil
    afterMacSignIn = false
    signedOut = false
    #if !os(tvOS)
    loginWarning = ""
    #endif
    busyElsewhere = false
    mustPair = false
    forgotten = false
    person = false
    pauseControllers(true)
    stop()
    active = false
    #if !os(tvOS)
    leaveLocked(unless: nil)
    #endif
  }
  /// On the worker: where to dial. For one more monitor that is a second host, which the
  /// computer starts when asked.
  private static func dial(_ route: String, _ beside: String?, _ s: Session) -> String {
    #if os(macOS)
    guard let beside else { return route }
    var at = [CChar](repeating: 0, count: 64)
    let n = live_beside_at(route, &s.settings, beside, &at, at.count)
    if n == 0 { s.refused = true }
    return n > 0 ? String(cString: at) : ""
    #else
    return route
    #endif
  }
  /// On the worker: dial fresh only beside `running` (see live_fresh_due).
  private func dialFresh(beside running: Session) {
    guard let make = freshDial, let dial = freshConnect else { return }
    let made = make()
    let epoch = freshEpoch
    freshDials += 1
    freshAt = CACurrentMediaTime()
    #if FIXTURE
    FileHandle.standardError.write(Data("fresh,\(Int(Date().timeIntervalSince1970 * 1000)),quiet\n".utf8))
    #endif
    freshQueue.async {
      let began = CACurrentMediaTime()
      let connected = dial(made)
      #if FIXTURE
      FileHandle.standardError.write(Data(
        "fresh-result,\(Int(Date().timeIntervalSince1970 * 1000)),\(Int((CACurrentMediaTime() - began) * 1000)) ms,\(connected ? "connected" : made.path)\n".utf8))
      #else
      _ = began
      #endif
      self.worker.async {
        self.freshDials -= 1
        guard connected else { return }
        // Only for the session it was dialed beside, and only once.
        guard epoch == self.freshEpoch, self.ready == nil, self.session === running,
          self.lock.withLock({ self.pumping })
        else {
          live_abandon(made.handle)
          live_close(made.handle)
          return
        }
        #if FIXTURE
        FileHandle.standardError.write(Data("switch,\(Int(Date().timeIntervalSince1970 * 1000)),fresh\n".utf8))
        #endif
        self.ready = made
      }
    }
  }
  /// On the worker: no fresh dial goes on, and one that connected is closed.
  private func endFresh() {
    freshEpoch += 1
    // They hold this Link: a closed window's must go. The next connect
    // makes them again.
    freshDial = nil
    freshConnect = nil
    if let made = ready {
      ready = nil
      live_abandon(made.handle)
      live_close(made.handle)
    }
  }
  func stop(drain: Bool = true, resizing: Bool = false, away: Bool = false, switching: Bool = false) {
    MainActor.assumeIsolated {
      #if !os(tvOS)
      tellLocked(nil)
      #endif
      surface?.cancelInput()
      lockedScreens.stopDesk()
      administrator = nil
      #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
      shown = nil
      #endif
      consumeModifiers(clearAll: true)
      if awake {
        awake = false
        #if !os(macOS)
        UIApplication.shared.isIdleTimerDisabled = false
        #endif
      }
    }
    lock.withLock { closing = drain }
    DispatchQueue.main.async {
      self.audio.stop()
      #if os(iOS) || os(tvOS)
      self.mouseSessionEnded()
      #endif
    }
    worker.async {
      #if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
      self.flight = nil
      #endif
      self.readable?.cancel()
      self.readable = nil
      self.timer?.cancel()
      self.timer = nil
      self.lock.withLock { self.pumping = false; self.newest = nil }
      if !switching { self.endFresh() }
      #if os(tvOS)
      self.controllers.release()
      #endif
      if let attached = self.attached { self.detachLocked(attached) }
      guard let s = self.session else { return }
      // Wait off the UI thread for already submitted drawables. Never hold
      // the display lock across a receipt or depend on a live network.
      _ = self.presentations.wait(timeout: .now() + 0.25)
      if drain {
        // Allow a backed-off SCTP retransmit. Reconnect interrupts the wait.
        let deadline = CACurrentMediaTime() + 18
        while self.lock.withLock({ self.closing }), CACurrentMediaTime() < deadline,
          live_drain(s.handle) == 1
        {
          if live_step(s.handle) < 0 { break }
          usleep(1000)
        }
      }
      #if os(macOS)
      if drain { self.base = []; self.movie = [] }
      #endif
      if resizing { _ = live_reconfigure(s.handle) }
      if away { live_away(s.handle) }
      live_close(s.handle)
      #if !os(tvOS)
      self.controllers.release()
      #endif
    }
  }
  #if !os(tvOS)
  // Spoken words need a focused field on an unlocked host to land in.
  var typeable: Bool { active && controlling && !macLocked && reconnecting == nil }
  @MainActor func dictate() {
    guard typeable || dictation.on else { return dictation.notice.send(T("Can’t dictate to \(hostName) right now.")) }
    dictation.toggle()
  }
  #endif
  // The person's input, always from the main thread.
  #if UI_TEST
  /// Tests: every action a session would send.
  nonisolated(unsafe) static var sent: ((Action) -> Void)?
  #endif
  #if !os(tvOS)
  /// A key pressed now belongs to the page for the PC's password (LockedLink.keeps).
  private var forPassword: Bool { MainActor.assumeIsolated { lockedScreens.keeps() } }
  #endif
  private func keyed(_ work: @escaping () -> Void) {
    #if os(iOS)
    if behind != nil { return behind!.append(work) }
    #endif
    worker.async(execute: work)
  }
  func send(_ event: Action) {
    #if !os(tvOS)
    if [4, 9].contains(event.kind) && forPassword { return }
    #endif
    #if UI_TEST
    Link.sent?(event)
    #endif
    let made = DispatchTime.now().uptimeNanoseconds
    let work = { [self] in
      guard pumping, let s = session else { return }
      live_input_waited(s.handle, DispatchTime.now().uptimeNanoseconds &- made)
      var a = event
      _ = live_input(s.handle, &a)
    }
    if [4, 9].contains(event.kind) { keyed(work) } else { worker.async(execute: work) }
  }
  #if os(macOS)
  /// The pointer left the picture with the button down: files that are dragged
  /// there go on in a drag here (Surface.drag).
  func dragOut() {
    worker.async {
      guard self.pumping, let s = self.session else { return }
      self.askedDrag = live_drag_out(s.handle) > 0
    }
  }
  func drop(_ files: [URL]) {
    worker.async {
      guard self.pumping, let s = self.session else { return }
      let paths = files.map { UnsafePointer(strdup($0.path)) }
      live_drop(s.handle, paths, paths.count)
      paths.forEach { free(UnsafeMutablePointer(mutating: $0)) }
    }
  }
  #endif
  /// A key on the key row goes down or up (live_key_hold): held as long as
  /// the finger is on it. A one-shot modifier lasts until it is let go.
  func keyHold(_ value: UInt16, down: Bool) {
    #if !os(tvOS)
    if down && forPassword { return }
    #endif
    #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--panel-keyboard-test") {
        FileHandle.standardError.write(Data("held,\(down ? 1 : 0),\(value),\(modifiers)\n".utf8))
      }
    #endif
    #if UI_TEST
    if let sent = Link.sent {
      var a = Action()
      (a.kind, a.key, a.modifiers) = (down ? 11 : 12, value, modifiers)
      return sent(a)
    }
    #endif
    let mods = modifiers
    keyed { [self] in
      guard self.pumping, let s = self.session else { return }
      _ = live_key_hold(s.handle, value, down, mods)
    }
    if !down { consumeModifiers() }
  }
  /// A key drawn here, by its USB usage, goes down or up with the modifiers
  /// latched for it (live_key_lend).
  func keyLend(_ usage: UInt16, down: Bool) {
    #if !os(tvOS)
    if down && forPassword { return }
    #endif
    #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--panel-keyboard-test") {
        FileHandle.standardError.write(Data("lent,\(down ? 1 : 0),\(usage),\(modifiers)\n".utf8))
      }
    #endif
    #if UI_TEST
    if let sent = Link.sent {
      var a = Action()
      (a.kind, a.key, a.modifiers) = (down ? 11 : 12, usage, modifiers)
      return sent(a)
    }
    #endif
    #if os(iOS)
    if down, usage == 25, pastes(modifiers, keyboard: false) { return pasteNewest() }
    #endif
    let mods = modifiers
    keyed { [self] in
      guard self.pumping, let s = self.session else { return }
      _ = live_key_lend(s.handle, usage, down, mods)
    }
    if !down { consumeModifiers() }
  }
  /// A key of this Mac's keyboard down or up, held on the host (live_mac_key).
  /// False when the host types text instead, so the caller sends that.
  /// `lone`: Command by itself, which is never Ctrl.
  @discardableResult func macKey(_ key: UInt16, down: Bool, modifiers: UInt16, lone: Bool = false) -> Bool {
    guard physicalKeys else { return false }
    // Use left Alt for either Command. Right Alt may be AltGr.
    let command: [UInt16: UInt16] = turnsCommand && !lone ? (commandIsAlt ? [55: 58, 54: 58] : [55: 59, 54: 62]) : [:]
    let code = heldHere[key] ?? command[key] ?? key
    let modifiers = lone ? modifiers : there(modifiers: modifiers)
    if !down && heldHere.removeValue(forKey: key) == nil { return true }
    // Command and Control held together are one key there: down with the first, up with the last.
    if heldHere.contains(where: { $0.key != key && $0.value == code }) {
      if down { heldHere[key] = code }
      return true
    }
    #if !os(tvOS)
    if down && forPassword { return true }
    #endif
    if down { heldHere[key] = code }
    #if UI_TEST
    if let sent = Link.sent, physicalKeys {
      var a = Action()
      a.kind = down ? 11 : 12
      a.key = code
      a.modifiers = modifiers
      sent(a)
      return true
    }
    #endif
    guard physicalKeys else { return false }
    worker.async {
      guard self.pumping, let s = self.session else { return }
      _ = live_mac_key(s.handle, code, down, modifiers)
    }
    return true
  }
  /// The computer's own keys behind a spot of the quick menu (ring.rs).
  func press(spot id: String) {
    var k = [UInt16](repeating: 0, count: 8)
    let n = id.withCString { live_ring_keys($0, remoteMac, remoteWindows, &k, k.count) }
    if n > 0 { combo(Array(k.prefix(n))) }
  }
  /// A key button of the person's own: its keys pressed together on the
  /// computer (live_combo). Says so when the computer can't take them.
  func combo(_ keys: [UInt16]) {
    #if UI_TEST
    if let sent = Link.sent {
      for (kind, list) in [(Int32(11), keys), (12, keys.reversed())] {
        for k in list { var a = Action(); a.kind = kind; a.key = k; sent(a) }
      }
      return
    }
    #endif
    #if os(iOS)
    if keys.count == 2, keys[1] == 25, let m = [224: 4, 227: 1, 228: 4, 231: 1][keys[0]] as UInt16?, pastes(m, keyboard: false) { return pasteNewest() }
    #endif
    keyed { [self] in
      guard self.pumping, let s = self.session else { return }
      let sent = keys.withUnsafeBufferPointer { live_combo(s.handle, $0.baseAddress, $0.count) }
      #if !os(tvOS)
      if sent == 0 { DispatchQueue.main.async { self.dictation.notice.send(T("Couldn’t send those keys to \(self.hostName).")) } }
      #endif
    }
  }
  /// A hardware keyboard's key by its USB usage down or up, held on the
  /// host (live_hid_key). False when the host types text instead.
  @discardableResult func hidKey(_ usage: UInt16, down: Bool, modifiers: UInt16) -> Bool {
    guard physicalKeys else { return false }
    #if !os(tvOS)
    if down && forPassword { return true }
    #endif
    keyed { [self] in
      guard self.pumping, let s = self.session else { return }
      _ = live_hid_key(s.handle, usage, down, modifiers)
    }
    return true
  }
  /// Lets go of every key on the row, as when the app leaves the screen.
  func keysUp() {
    heldHere = [:]
    waiting = [:]
    commandIsAlt = false
    #if UI_TEST
    if let sent = Link.sent {
      var a = Action()
      a.kind = 12
      a.key = 0xFFFF
      sent(a)
    }
    #endif
    worker.async {
      guard self.pumping, let s = self.session else { return }
      _ = live_keys_up(s.handle)
    }
  }
  /// Whether a computer's sound plays here: on unless turned off for it.
  static func soundHere(_ id: String) -> Bool {
    UserDefaults.standard.object(forKey: "sound.\(id)") as? Bool ?? true
  }
  /// Turns this computer's sound here on or off, and remembers it for it.
  func setSoundHere(_ on: Bool) {
    audio.listen = on
    audio.configure()
    if let id = selected?.id { UserDefaults.standard.set(on, forKey: "sound.\(id)") }
  }
  func key(_ value: UInt16, special: Bool = false) {
    #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--panel-keyboard-test") {
        FileHandle.standardError.write(Data("typed,\(special ? 9 : 4),\(value),\(modifiers)\n".utf8))
      }
    #endif
    #if os(iOS)
    if !special, value == 118, pastes(modifiers, keyboard: false) {
      consumeModifiers()
      return pasteNewest()
    }
    #endif
    send(
      Action(
        kind: special ? 9 : 4, x: 0, y: 0, phase: 0, momentum: 0, key: value,
        modifiers: special && value == 55 ? 0 : modifiers, input_seq: 0))
    consumeModifiers()
  }
}

#if os(iOS)
final class Keys: UIView, UIKeyInput {
  weak var link: Link?
  override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none }
  override var canBecomeFirstResponder: Bool { true }
  var hasText: Bool { true }
  var autocorrectionType: UITextAutocorrectionType = .no
  var smartQuotesType: UITextSmartQuotesType = .no
  var smartDashesType: UITextSmartDashesType = .no
  var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
  var autocapitalizationType: UITextAutocapitalizationType = .none
  override func didMoveToWindow() {
    super.didMoveToWindow()
    for name in [Notification.Name.GCKeyboardDidConnect, .GCKeyboardDidDisconnect] {
      NotificationCenter.default.removeObserver(self, name: name, object: nil)
      if window != nil { NotificationCenter.default.addObserver(self, selector: #selector(listen), name: name, object: nil) }
    }
    listen()
  }
  /// The phone's own keyboard is wanted.
  var requested = false { didSet { if requested != oldValue { listen() } } }
  /// A hardware keyboard reaches the computer without it too, and nothing shows then.
  private let nothing = UIView()
  override var inputView: UIView? { requested ? nil : nothing }
  @objc func listen() {
    guard window != nil else { return }
    if requested || GCKeyboard.coalesced != nil {
      if isFirstResponder { reloadInputViews() } else if requested || !Self.writing { becomeFirstResponder() }
    } else if isFirstResponder {
      resignFirstResponder()
    }
  }
  /// Somebody writes in a field of the app.
  private static var writing: Bool {
    found = nil
    UIApplication.shared.sendAction(#selector(UIResponder.laminarFocus), to: nil, from: nil, for: nil)
    return found is UITextInput
  }
  fileprivate static weak var found: UIResponder?
  func insertText(_ text: String) {
    #if FIXTURE
    if CommandLine.arguments.contains("--burst-test") {
      FileHandle.standardError.write(
        Data("burst,\(UInt64(CACurrentMediaTime()*1e9)),\(text.utf16.count)\n".utf8))
    }
    #endif
    // Text always goes to the host. A hardware keyboard's command letter
    // (D, T, P, Q with the controls open) is taken by its shortcut first
    // and never arrives here.
    for c in text.utf16 { link?.key(c == 10 ? 13 : c) }
  }
  func deleteBackward() { link?.key(8) }
  /// A hardware keyboard's keys are held on the computer for as long as here
  /// (games look at which keys are down), when it takes held keys. Text no
  /// US key makes (another layout, Option characters) still goes as text,
  /// and with the bar open its letters act here, as before.
  private var heldHere: Set<UIKeyboardHIDUsage> = []
  private var waiting: [Int: Bool] = [:]
  private func held(_ press: UIPress) -> UIKey? {
    guard let key = press.key, let link, link.physicalKeys, link.controlling, !link.controlsOpen else { return nil }
    let text = Array(key.characters.utf16)
    let typed = text.count == 1 ? UInt32(text[0]) : 0
    return live_as_key(UInt16(key.keyCode.rawValue), typed, wire(key.modifierFlags), false) ? key : nil
  }
  private func wire(_ f: UIKeyModifierFlags) -> UInt16 {
    (f.contains(.command) ? 1 : 0) | (f.contains(.alternate) ? 2 : 0) | (f.contains(.control) ? 4 : 0) | (f.contains(.shift) ? 8 : 0)
  }
  /// A key down or up there. Command with another key is Ctrl on a Windows or
  /// Linux computer (Link.turnsCommand), as on the Mac app.
  private func hold(_ usage: Int, down: Bool, _ flags: UIKeyModifierFlags) {
    guard let link else { return }
    let command = [227: 224, 231: 228][usage]
    // Held together with Control it is one key there: down with the first, up with the last.
    if link.turnsCommand, let ctrl = command ?? ([224, 228].contains(usage) ? usage : nil) {
      let other = ctrl == usage ? ctrl + 3 : ctrl
      if waiting[other] == true || heldHere.contains(where: { $0.rawValue == other }) { return }
    }
    link.hidKey(UInt16(link.turnsCommand ? command ?? usage : usage), down: down, modifiers: link.there(modifiers: wire(flags)))
  }
  override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    var rest = Set<UIPress>()
    for p in presses {
      if let key = p.key, key.keyCode == .keyboardEscape, wire(key.modifierFlags) == 0,
        let link, !link.controlsOpen, link.dictation.escape() { continue }
      guard let key = held(p) else { rest.insert(p); continue }
      let u = key.keyCode.rawValue
      // Option and Command go down there only with the next held key: Option
      // and e that types é goes as é, and Command twice stays here.
      if [226, 227, 230, 231].contains(u) {
        waiting[u] = false
        if let link, [227, 231].contains(u) && wire(key.modifierFlags) == 1 {
          // A second press soon after: the double tap for the bar, not Start.
          link.loneDoubled = link.loneSend != nil
          link.loneSend?.cancel()
          link.loneSend = nil
          link.loneCommand = (UInt16(u), p.timestamp)
        } else {
          link?.clearLone()
        }
        continue
      }
      link?.clearLone()
      let letter = key.charactersIgnoringModifiers.lowercased()
      if letter == "v" || u == 25 && letter.first?.isASCII != true, let link, link.pastes(wire(key.modifierFlags), keyboard: true) {
        // Command V is the system's own Paste, which calls paste below.
        if wire(key.modifierFlags) == 1 { rest.insert(p) } else { link.pasteNewest() }
        continue
      }
      for (w, sent) in waiting where !sent {
        hold(w, down: true, key.modifierFlags)
        waiting[w] = true
      }
      heldHere.insert(key.keyCode)
      hold(u, down: true, key.modifierFlags)
    }
    if !rest.isEmpty { super.pressesBegan(rest, with: event) }
  }
  override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    var rest = Set<UIPress>()
    for p in presses {
      if let key = p.key, let sent = waiting.removeValue(forKey: key.keyCode.rawValue) {
        if sent { hold(key.keyCode.rawValue, down: false, key.modifierFlags) }
        else { lone(UInt16(key.keyCode.rawValue), at: p.timestamp) }
        continue
      }
      guard let key = p.key, heldHere.remove(key.keyCode) != nil else { rest.insert(p); continue }
      hold(key.keyCode.rawValue, down: false, key.modifierFlags)
    }
    if !rest.isEmpty { super.pressesEnded(rest, with: event) }
  }
  /// The computer presses its own keys to paste, so none may be down there. The
  /// modifiers still held here go down again with the next key.
  func letGo() {
    link?.keysUp()
    for u in [224, 225, 226, 227, 228, 229, 230, 231] {
      let held = UIKeyboardHIDUsage(rawValue: u).map { heldHere.remove($0) != nil } ?? false
      if held || waiting[u] != nil { waiting[u] = false }
    }
  }
  override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
    if action == #selector(paste(_:)) { return link?.pastes(1, keyboard: true) == true }
    return super.canPerformAction(action, withSender: sender)
  }
  override func paste(_ sender: Any?) { link?.pasteNewest() }
  override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
    link?.clearLone()
    pressesEnded(presses, with: event)
  }
  /// Command let go with nothing else pressed: Start on a Windows host
  /// (Super on Linux), as on the Mac app (MacInput's holdModifier).
  private func lone(_ usage: UInt16, at time: TimeInterval) {
    guard let link, let lone = link.loneCommand, lone.key == usage else { return }
    link.loneCommand = nil
    let doubled = link.loneDoubled
    link.loneDoubled = false
    guard !doubled, time - lone.at < 0.8, link.selected?.mac != true, link.gameHz == 0 else { return }
    let send = DispatchWorkItem { [link] in
      link.loneSend = nil
      guard link.controlling, !link.controlsOpen else { return }
      link.hidKey(usage, down: true, modifiers: 1)
      link.hidKey(usage, down: false, modifiers: 0)
    }
    link.loneSend = send
    DispatchQueue.main.asyncAfter(deadline: .now() + DoubleTap.window, execute: send)
  }
  override func resignFirstResponder() -> Bool {
    link?.clearLone()
    if !heldHere.isEmpty || waiting.values.contains(true) { link?.keysUp() }
    heldHere = []
    waiting = [:]
    return super.resignFirstResponder()
  }
}
/// A photo from the picker, copied out of the place that iOS empties again.
struct PhotoFile: Transferable {
  let url: URL
  static let folder = URL.temporaryDirectory.appendingPathComponent("picked")
  static var transferRepresentation: some TransferRepresentation {
    FileRepresentation(importedContentType: .image) {
      let folder = folder.appendingPathComponent(UUID().uuidString)
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      let copy = folder.appendingPathComponent($0.file.lastPathComponent)
      try FileManager.default.copyItem(at: $0.file, to: copy)
      return PhotoFile(url: copy)
    }
  }
}
extension UIImage {
  /// As a PNG: upright, and with at most 16 million pixels.
  func toPaste() -> Data? {
    let pixels = CGSize(width: size.width * scale, height: size.height * scale)
    let less = min(1, sqrt(16_000_000 / max(1, pixels.width * pixels.height)))
    let whole = CGSize(width: max(1, (pixels.width * less).rounded(.down)), height: max(1, (pixels.height * less).rounded(.down)))
    let format = UIGraphicsImageRendererFormat()
    format.scale = 1
    format.preferredRange = .standard
    return UIGraphicsImageRenderer(size: whole, format: format).pngData { _ in draw(in: CGRect(origin: .zero, size: whole)) }
  }
}
struct Keyboard: UIViewRepresentable {
  let link: Link
  let visible: Bool
  func makeUIView(context: Context) -> Keys {
    let k = Keys()
    k.link = link
    link.keys = k
    return k
  }
  func updateUIView(_ v: Keys, context: Context) {
    v.requested = visible
    v.listen()
  }
}
extension UIResponder {
  @objc fileprivate func laminarFocus() { Keys.found = self }
}

#endif
// Coordinates are local to the same full-window reader as the Metal view.
/// Where a phone shows the remote screen: the largest fit, centred, in the
/// screen's safe area kept clear of its rounded corners, so the desktop's
/// own corners (menus, close buttons) are never cut. The desktop is asked for
/// in exactly this shape, so it fills it with no bars.
private struct Panels {
  let display: CGRect
  let input: CGRect
  init(_ size: CGSize, _ half: Bool, _ division: CGRect?) {
    let full = CGRect(origin: .zero, size: size)
    guard half else {
      display = full
      input = .zero
      return
    }
    let band = division.map { full.intersection($0) } ?? .null
    let valid =
      !band.isNull && (band.width > size.width * 0.8 || band.height > size.height * 0.8)
      && band.midX > 60 && band.midY > 60
    // The inner screen rotates a quarter turn relative to the cover.
    let horizontal = valid ? band.width > band.height : size.width < size.height
    if horizontal {
      let y = valid ? band.maxY : full.midY
      display = CGRect(x: 0, y: 0, width: size.width, height: valid ? band.minY : y)
      input = CGRect(x: 0, y: y, width: size.width, height: size.height - y)
    } else {
      let x = valid ? band.maxX : full.midX
      display = CGRect(x: 0, y: 0, width: valid ? band.minX : x, height: size.height)
      input = CGRect(x: x, y: 0, width: size.width - x, height: size.height)
    }
  }
}

#if os(iOS)
extension View {
  @ViewBuilder fileprivate func observeFold(_ link: Link, _ geo: GeometryProxy) -> some View {
    if #available(iOS 27.1, *) {
      let frame = geo.reservedRegions(kind: .division).first?.frame
      self.onChange(of: frame, initial: true) {
        link.division = frame
        link.resize(geo.size, link.screenScale)
      }.onHingeChange { _, update in
        #if FIXTURE && targetEnvironment(simulator)
          FileHandle.standardError.write(
            Data("hinge \(String(describing: update.hinge)) \(String(describing: frame))\n".utf8))
          if CommandLine.arguments.contains("--geometry-test") { return }
        #endif
        link.posture(update.hinge?.status == .partiallyOpen)
      }
    } else {
      self
    }
  }
}

final class PadView: UIView {
  override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none }
}
/// The space behind the picture and the bar. In pointer mode a finger on it
/// moves the pointer, taps and drags as on the picture.
private struct Backdrop: UIViewRepresentable {
  let link: Link
  func makeUIView(context: Context) -> PadView {
    let v = PadView()
    v.backgroundColor = .black
    v.isMultipleTouchEnabled = true
    link.backdrop = v
    return v
  }
  func updateUIView(_ v: PadView, context: Context) {}
}
/// The sides of the half-open Duo's lower part, where the quick menu is pulled from.
private struct Sides: UIViewRepresentable {
  func makeUIView(context: Context) -> PadView { PadView() }
  func updateUIView(_ v: PadView, context: Context) {}
}
private struct Trackpad: UIViewRepresentable {
  let link: Link
  func makeUIView(context: Context) -> PadView {
    let v = PadView()
    v.isMultipleTouchEnabled = true
    link.pad = v
    return v
  }
  func updateUIView(_ v: PadView, context: Context) {}
}

private struct InputPanel: View {
  @ObservedObject var link: Link
  @Binding var keyboard: Bool
  static let special: [String: UInt16] = [
    "F1": 122, "F2": 120, "F3": 99, "F4": 118, "F5": 96, "F6": 97,
    "F7": 98, "F8": 100, "F9": 101, "F10": 109, "F11": 103, "F12": 111,
  ]
  /// Where each key is, as a USB usage.
  static let usages: [String: UInt16] = {
    var all: [String: UInt16] = ["Return": 40, "⌫": 42, "Space": 44] // English
    for (i, c) in "abcdefghijklmnopqrstuvwxyz1234567890".enumerated() { all[String(c)] = UInt16(4 + i) }
    for (c, u) in zip("-=[]\\;'`,./", [45, 46, 47, 48, 49, 51, 52, 53, 54, 55, 56]) { all[String(c)] = UInt16(u) }
    for i in 1...12 { all["F\(i)"] = UInt16(57 + i) }
    return all
  }()
  /// A computer that takes no held keys gets a press.
  private func press(_ title: String) {
    if let code = Self.special[title] { return link.key(code, special: true) }
    link.key(["Space": 32, "Return": 13, "⌫": 8][title] ?? title.utf16.first!) // English
  }
  func row(_ keys: [String]) -> some View {
    HStack(spacing: 4) {
      ForEach(keys, id: \.self) { title in
        // Held there while the finger is on it: games look at what is down.
        RepeatKey(repeats: true, action: { press(title) },
                  hold: link.physicalKeys ? { link.keyLend(Self.usages[title]!, down: $0) } : nil) {
          Text(link.modifiers & 8 != 0 && title.count == 1 ? title.uppercased() : title).font(
            .system(size: title.count > 1 ? 13 : 17, weight: .medium)
          )
          .minimumScaleFactor(0.65).lineLimit(1)
        }.accessibilityLabel(title)
      }
    }
  }
  var body: some View {
    GeometryReader { geo in
      let narrow = geo.size.width < 520
      VStack(spacing: 6) {
        HStack {
          Label(T("Trackpad"), systemImage: "rectangle.dashed").font(.subheadline.weight(.medium))
          Spacer()
          IfDictation(dictation: link.dictation) { on in
            Button { link.dictate() } label: {
              Label(on ? T("Stop") : T("Dictate"), systemImage: "waveform").font(.subheadline)
            }.accessibilityLabel(on ? T("Stop dictation") : T("Dictate")).foregroundStyle(.cyan).padding(.trailing, 12)
          }
          Button {
            keyboard.toggle()
          } label: {
            Label(keyboard ? T("Hide keys") : T("Keyboard"), systemImage: "keyboard").font(.subheadline)
          }.foregroundStyle(.cyan)
        }.padding(.horizontal, 4).frame(height: 36)
        ModifierRow(link: link)
        if keyboard {
          VStack(spacing: 4) {
            let functions = (1...12).map { "F" + String($0) }
            if narrow {
              row(Array(functions.prefix(6)))
              row(Array(functions.suffix(6)))
            } else {
              row(functions)
            }
            ForEach(["1234567890-=", "qwertyuiop[]", "asdfghjkl;'", "zxcvbnm,./"], id: \.self) {
              letters in
              row(letters.map { String($0) })
            }
            row(["`", "\\", "⌫", "Space", "Return"]) // English
          }.frame(height: min(narrow ? 350 : 246, geo.size.height * (narrow ? 0.55 : 0.66)))
        }
        ZStack {
          RoundedRectangle(cornerRadius: 18).fill(Color.white.opacity(0.055))
            .overlay(RoundedRectangle(cornerRadius: 18).stroke(.white.opacity(0.16)))
          if !keyboard || narrow {
            VStack(spacing: 9) {
              Image(systemName: "hand.draw").font(.title2)
              Text(T("Slide to move · Tap then slide to drag\nTwo fingers to scroll or right-click"))
                .font(.footnote).multilineTextAlignment(.center)
            }.foregroundStyle(.secondary).padding(.horizontal, 18)
          }
          Trackpad(link: link)
        }
      }.padding(.horizontal, narrow ? 16 : 26).padding(.top, 6).padding(.bottom, 22)
    }.foregroundStyle(.white).background(Color(red: 0.07, green: 0.10, blue: 0.15))
      .overlay { HStack { Sides().frame(width: 16); Spacer(minLength: 0); Sides().frame(width: 16) } }
  }
}

#endif
#if os(macOS)
#if !UI_TEST
@main struct Viewer: App {
  @StateObject private var sessions = Sessions()
  @StateObject private var computers = Computers()
  @State private var size = 0
  @State private var scale = 1

  init() {
    Say.start()
    NSWindow.allowsAutomaticWindowTabbing = false // Each computer has a window of its own.
    Self.forwardPairing()
    LastWindow.watch()
    // Control-Command-F always full-screens the viewer's own window, even
    // while the stream view would otherwise forward keys to the remote.
    NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
      guard e.keyCode == 3, e.modifierFlags.intersection(.deviceIndependentFlagsMask) == [.control, .command],
        let window = NSApp.keyWindow
      else { return e }
      if !e.isARepeat {
        window.turnFullScreen()
      }
      return nil
    }
  }

  /// `Laminar --pair CODE` over SSH: the sharing engine answers, as if it
  /// had been called itself, so the command people type says only "Laminar".
  static func forwardPairing() {
    let args = CommandLine.arguments
    guard args.dropFirst().first?.hasPrefix("--pair") == true else { return }
    let engine = NSHomeDirectory() + "/Applications/Laminar Host.app/Contents/MacOS/laminar-host"
    guard FileManager.default.isExecutableFile(atPath: engine) else {
      FileHandle.standardError.write(Data("Sharing isn’t set up on this Mac yet: open Laminar and turn on sharing first.\n".utf8)) // English
      exit(1)
    }
    let argv = ([engine] + args.dropFirst()).map { strdup($0) } + [nil]
    execv(engine, argv)
    FileHandle.standardError.write(Data("Couldn’t pair the device: \(String(cString: strerror(errno)))\n".utf8)) // English
    exit(1)
  }

  /// Brings the list of computers to the front and tells it what the menu bar asked for.
  private func list(_ what: Notification.Name) {
    sessions.open?(id: "viewer")
    DispatchQueue.main.async { NotificationCenter.default.post(name: what, object: nil) }
  }

  var body: some Scene {
    Window("Laminar", id: "viewer") {
      ComputerList(computers: computers, sessions: sessions, size: $size, scale: $scale) {
        let link = sessions.link($0.id)
        guard !link.active, !link.desired else { return }
        // The scene has no screen of its own: its displayScale is 1.
        link.start($0, $1, $2, computers, size, scale, Link.streamSize($0), Link.streamScreen($0)?.backingScaleFactor ?? 2)
      }
      #if UPDATES
      .onAppear { Updates.shared.start(sessions) }
      #endif
    }.windowToolbarStyle(.unified).defaultSize(width: 860, height: 620)
    .commands {
      // The Settings page in the window's sidebar, as on Windows.
      CommandGroup(replacing: .appSettings) {
        Button(T("Settings…")) { list(ComputerList.openSettings) }.keyboardShortcut(",")
      }
      // Here too: SwiftUI builds a menu inside the window only once it opens,
      // so until then the ⌘N that "By address…" shows there did nothing.
      CommandGroup(replacing: .newItem) {
        Button(T("Add computer…")) { list(ComputerList.addComputer) }.keyboardShortcut("n")
      }
      CommandGroup(replacing: .appInfo) {
        Button(T("About Laminar")) {
          let info = Bundle.main.infoDictionary
          let build = info?["LaminarBuild"] as? String ?? info?["CFBundleVersion"] as? String ?? "1"
          NSApp.orderFrontStandardAboutPanel(options: [.version: build])
        }
        #if UPDATES
        Button(T("Check for Updates…")) { Updates.shared.look() }
        #endif
      }
      // While a session has the keyboard, ⌘Q and ⌘W go to the computer;
      // these stay one click away (and ⌘ twice, then the shortcut).
      CommandMenu(T("Session")) {
        Button(T("Quick menu")) { sessions.showMenu() }.disabled(sessions.menu == nil)
        Button(T("End session")) { sessions.end() }.disabled(sessions.menu == nil)
      }
    }
    WindowGroup("Laminar", id: "stream", for: String.self) { id in
      if let id = id.wrappedValue, let link = sessions.existing(id) { SessionView(link: link).id(ObjectIdentifier(link)) }
    }.defaultLaunchBehavior(.suppressed).restorationBehavior(.disabled).commandsRemoved()
      .defaultSize(width: 1280, height: 800)
    WindowGroup("Laminar", id: "beside", for: BesideWindow.self) { value in
      if let value = value.wrappedValue, let first = sessions.existing(value.computer) {
        BesideView(first: first, monitor: value.monitor).id(value)
      }
    }.defaultLaunchBehavior(.suppressed).restorationBehavior(.disabled).commandsRemoved()
      .defaultSize(width: 1280, height: 800)
  }
}
#endif
#else
@main struct Viewer: App {
  init() { Say.start() }
  var body: some Scene {
    #if FIXTURE && os(iOS) && targetEnvironment(simulator)
    WindowGroup { Turned { ViewerContent() } }
    #elseif os(tvOS)
    WindowGroup { SteamRoot { ViewerContent() }.ignoresSafeArea() }
    #else
    WindowGroup { ViewerContent() }
    #endif
  }
}
#if FIXTURE && os(iOS) && targetEnvironment(simulator)
/// --sideways: pictures of a phone held that way. It turns before anything
/// shows, as a sheet that is already up would keep it upright.
struct Turned<Content: View>: View {
  @State private var ready = !CommandLine.arguments.contains("--sideways")
  @ViewBuilder let content: () -> Content
  var body: some View {
    if ready { content() } else {
      Color.black.ignoresSafeArea().task {
        try? await Task.sleep(for: .seconds(0.5))
        (UIApplication.shared.connectedScenes.first as? UIWindowScene)?.requestGeometryUpdate(.iOS(interfaceOrientations: .landscapeRight))
        try? await Task.sleep(for: .seconds(1.2))
        ready = true
      }
    }
  }
}
#endif
struct ViewerContent: View {
  @StateObject var link = Link()
  @State var keyboard = false
  @State var covered: CGFloat = 0
  @State var keyboardDuration = 0.25
  @State var scale = 1
  @State var size = 0
  @Environment(\.displayScale) var density
  @StateObject var computers = Computers()
  // A session was showing when the app went to the background.
  @State var wasShowing = false
  @Environment(\.scenePhase) var phase
  private func content(_ insets: EdgeInsets) -> some View {
    GeometryReader { geo in
      Group {
        if link.active && !link.finishingPair {
          Group {
            #if os(iOS)
              ZStack(alignment: .top) {
                let panels = Panels(geo.size, link.halfOpen, link.division)
                let fit = Fit(geo.size, insets, phone: UIDevice.current.userInterfaceIdiom == .phone,
                              panel: panels.display, covered: link.halfOpen ? 0 : covered)
                let screen = fit.screen
                #if FIXTURE && targetEnvironment(simulator)
                let _ = Geometry.note(geo.size, insets, link.halfOpen)
                #endif
                let area = CGRect(x: screen.minX, y: screen.minY, width: screen.width,
                                  height: max(1, screen.height - (!link.halfOpen && keyboard ? 56 : 0)))
                let stream = CGSize(width: link.streamWidth, height: link.streamHeight)
                // With the keyboard up the picture keeps its width, as it was
                // without the keyboard, and shows the part around the last
                // touch (Surface.foot), instead of shrinking to fit what's left.
                let fitted = Fit.rect(in: fit.bare, stream: stream)
                let whole = CGRect(x: screen.midX - fitted.width / 2, y: screen.minY,
                                   width: fitted.width, height: fitted.height)
                let live = phase == .active && !link.suspended && !link.lost && link.reconnecting == nil
                // The keyboard can still cover the screen just after dismissal.
                let typing = keyboard || covered > 0
                let strips = fit.strips(fitted: fitted, keyboard: typing, live: live)
                let scroll = !link.halfOpen && (keyboard || (strips != nil && typing)) && stream.height > 0
                  && whole.height > area.height + 0.5
                let foot = scroll ? 1 - area.height / whole.height : 0
                let picture = scroll
                  ? CGRect(x: whole.minX, y: area.minY, width: whole.width, height: area.height)
                  : Fit.rect(in: area, stream: stream)
                Backdrop(link: link)
                let continued = link.pictureRevision == link.revision ? strips : nil
                // The drawable always reaches both ends. Clip it above the keys.
                let extra = continued.map {
                  Strips(top: $0.top, bottom: geo.size.height - $0.top - fitted.height)
                }
                let above = continued == nil ? 0 : screen.minY
                let below = continued == nil || typing ? 0 : geo.size.height - screen.maxY
                let top = fit.sideways || continued != nil ? 0 : Fit.corner
                let bottom = fit.sideways || (continued?.bottom ?? 0) > 0 ? 0 : Fit.corner
                VStack(spacing: 4) {
                  Display(link: link, foot: foot, strips: extra).id(link.revision)
                    .animation(extra == nil ? nil : .easeOut(duration: keyboardDuration), value: foot)
                    .padding(.top, -(extra?.top ?? 0))
                    .padding(.bottom, -(extra?.bottom ?? 0))
                    .frame(width: scroll ? whole.width : nil, height: scroll ? whole.height : picture.height)
                    .frame(width: scroll ? screen.width : nil, height: scroll ? area.height : nil, alignment: .top)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: scroll ? .top : .center)
                    .padding(.top, above).padding(.bottom, below)
                    .clipShape(UnevenRoundedRectangle(topLeadingRadius: top, bottomLeadingRadius: bottom,
                                                      bottomTrailingRadius: bottom, topTrailingRadius: top, style: .circular))
                    .padding(.top, -above).padding(.bottom, -below)
                  // As wide as the keyboard under it, so the columns line up.
                  if !link.halfOpen && keyboard {
                    ModifierRow(link: link) { keyboard = false }
                      .frame(width: link.keyboardFrame.isNull ? screen.width : link.keyboardFrame.width)
                      .offset(x: link.keyboardFrame.isNull ? 0
                        : link.keyboardFrame.midX - screen.midX)
                      .frame(width: screen.width)
                  }
                }
                .frame(width: screen.width, height: screen.height)
                .position(x: screen.midX, y: screen.midY)
                Keyboard(link: link, visible: keyboard && !link.halfOpen).frame(width: 0, height: 0)
                if link.halfOpen {
                  let controls = panels.input.intersection(CGRect(x: 0, y: 0, width: geo.size.width,
                    height: max(1, geo.size.height - insets.bottom)))
                  InputPanel(link: link, keyboard: $keyboard)
                    .frame(width: controls.width, height: controls.height)
                    .position(x: controls.midX, y: controls.midY)
                }
                #if FIXTURE && targetEnvironment(simulator)
                if CommandLine.arguments.contains("--ui-stream") {
                  // Stand-in picture for layout pictures: no stream in previews.
                  ExampleDesktop()
                    .frame(width: whole.width, height: scroll ? whole.height : picture.height)
                    .frame(width: picture.width, height: picture.height, alignment: .top).clipped()
                    .position(x: picture.midX, y: picture.midY)
                    .allowsHitTesting(false)
                }
                #endif
                ViewerControls(link: link, menu: link.menu, keyboard: $keyboard, screen: screen, window: geo.size)
              }
              // The phone's keyboard doesn't come back over the session when that page closes.
              .onReceive(link.lockedScreens.$open) { if $0 { keyboard = false } }
              .onChange(of: link.halfOpen) {
                link.surface?.cancelInput()
                keyboard = false
                link.consumeModifiers(clearAll: true)
                #if FIXTURE && targetEnvironment(simulator)
                  if link.halfOpen && CommandLine.arguments.contains("--panel-keys-test") {
                    keyboard = true
                  }
                #endif
              }
            #else
              SessionView(link: link)
            #endif
          }
          .onChange(of: geo.size) { link.resize(geo.size, density) }
          .onChange(of: density) { link.resize(geo.size, density) }
          #if os(iOS)
          .onChange(of: insets) { link.safe = insets; link.resize(geo.size, density) }
          #endif
        } else {
          #if os(tvOS)
          TVHome(computers: computers, link: link) { computer, code, choice in
            link.start(computer, code, choice, computers, size, scale, geo.size, density)
          }
          #else
          ComputerList(computers: computers, link: link, size: $size, scale: $scale) {
            computer, code, choice in
            #if os(iOS)
            link.safe = insets
            #endif
            link.start(computer, code, choice, computers, size, scale, geo.size, density)
          }
          .safeAreaPadding(insets)
          #endif
        }
      }
      #if os(iOS)
      .observeFold(link, geo)
      .lockedScreens(link)
      #endif
      .onAppear {
        #if FIXTURE && os(tvOS)
        if CommandLine.arguments.contains("--pair-screen") { return }
        #endif
        #if FIXTURE && targetEnvironment(simulator)
        if CommandLine.arguments.contains("--ui-preview") {
          link.selected = Computer(id: "workshop", address: "workshop", name: "Workshop")
          // --ui-monitors: with several monitors, for Screen's list.
          if CommandLine.arguments.contains("--ui-monitors") {
            link.selected?.monitors = [.init(id: "a", name: "Dell AW3418DW"), .init(id: "c", name: "ASUS VE278, left"), .init(id: "b", name: "ASUS VE278, right")]
            link.sessionChoice.shown = .init(screen: .host, monitor: "b")
          }
          link.active = true
          // The same example as every viewer's pictures.
          link.stats = Link.Stats(rtt: 9, loss: 0, kbps: 3100, fps: 60, path: "Direct")
          // --ui-widest=NAME: the widest numbers beside a long name.
          if let name = argument("--ui-widest") {
            link.selected = Computer(id: "wide", address: name, name: name)
            link.stats = Link.Stats(rtt: 125, loss: 0, kbps: 100_000, fps: 120, path: "Direct")
          }
          #if !os(tvOS)
          link.dictation.previewReady()
          #endif
          // --ui-mic-use N: the microphone switched on, an app there listening
          // (1) or not (0); --ui-no-mic: a computer without one.
          let use = argument("--ui-mic-use").flatMap(Int32.init)
          let ready = !CommandLine.arguments.contains("--ui-no-mic")
          link.audio.previewReady(use ?? -1, ready: ready)
          // Again after the session's start, which turns the switch off.
          DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
            link.audio.previewReady(use ?? -1, ready: ready)
            if use != nil { link.audio.mic = true }
          }
          // --ui-rtt 420: a link that slow. --ui-mac-locked: a Mac that asks for its password.
          if let ms = argument("--ui-rtt").flatMap(Double.init) {
            for wait in 0..<4 {
              DispatchQueue.main.asyncAfter(deadline: .now() + Double(wait)) { (link.stats.rtt, link.stats.health) = (ms, ms > 200 ? 0 : 1) }
            }
          }
          link.macLocked = CommandLine.arguments.contains("--ui-mac-locked")
          link.adminFront = CommandLine.arguments.contains("--ui-admin")
          // --ui-asks: a permission prompt is up there, also with --ui-reconnecting.
          if CommandLine.arguments.contains("--ui-asks") { (link.macLocked, link.hostAsks, link.retryAsking) = (true, true, true) }
          if let text = argument("--ui-copying") { link.copying = text }
          if CommandLine.arguments.contains("--ui-reconnecting") { link.reconnecting = Date() }
          if CommandLine.arguments.contains("--ui-lost") { link.lost = true }
          // --ui-over taken|ended|hevc|busy|old|away: the other ways a session ends.
          if let why = argument("--ui-over") {
            (link.takenOver, link.endedWhy, link.busyElsewhere, link.mustPair) = (why == "taken", why == "ended" ? 2 : why == "hevc" ? 6 : 0, why == "busy" || why == "old", why == "old")
            #if os(iOS)
            // After the look that a lost session starts by itself.
            if why == "mac-away" { link.selected?.mac = true }
            if why == "away" || why == "mac-away" { Task { try? await Task.sleep(for: .seconds(1)); link.signedOut = true } }
            #endif
            link.lost = true
          }
          if CommandLine.arguments.contains("--ui-forgotten") {
            link.forgotten = true
            link.endedWhy = 3
            link.lost = true
          }
          if let size = argument("--ui-stream")?.split(separator: "x").compactMap({ Int($0) }), size.count == 2 {
            link.streamWidth = size[0]
            link.streamHeight = size[1]
            #if os(iOS)
            (link.controlling, link.takesCopies) = (true, true)  // Paste, Send photos and Send files are only there then.
            #endif
          }
          #if os(iOS)
          if CommandLine.arguments.contains("--ui-keyboard") { keyboard = true }
          if CommandLine.arguments.contains("--ui-windows") { link.remoteWindows = true }
          if CommandLine.arguments.contains("--ui-half-open") { link.posture(true) }
          if let words = argument("--ui-dictate") { words.isEmpty ? link.dictation.previewLoading() : link.dictation.preview(words) }
          if CommandLine.arguments.contains("--ui-mic") { link.audio.mic = true }
          // --ui-locked take|denied|controlling|asks|asks-there|locked|says|prompt|waiting|again|signin|linux, with --ui-locked-picture FILE.
          if let what = argument("--ui-locked") {
            var pc = Computer(id: "locked-test", address: "Office PC", name: "Office PC")
            pc.windows = true
            if what == "asks-there" { pc.id = "not-let-in" }
            if ["take", "denied", "controlling"].contains(what) {
              pc.id = "locked-test-desk-" + what
              link.selected = pc
              link.refreshAdmin()
              link.adminFront = what != "controlling"
              if !link.adminFront { link.administrator = "Task Manager" }  // English
              return
            }
            link.selected = pc
            (link.macLocked, link.hostAsks) = (true, what == "asks" || what == "asks-there")
            if what == "says" { link.lockedScreens.says = "Office PC can’t show this screen\nSomeone needs to respond at Office PC." }
            if let file = argument("--ui-locked-picture"), let picture = UIImage(contentsOfFile: file)?.cgImage {
              link.lockedScreens.preview(what == "signin" ? .lock : what == "linux" ? .keyboard : .prompt, picture, name: "Office PC",
                                         ready: what != "again" && what != "waiting", again: what == "again")
            }
          }
          #endif
          return
        }
        #endif
        if argument("--connect") != nil && !link.desired {
          link.native = !CommandLine.arguments.contains("--desktop")
          #if FIXTURE && targetEnvironment(simulator)
            if CommandLine.arguments.contains("--large-desktop") {
              link.native = false
              link.density = 2
              link.desktopWidth = 3840
              link.desktopHeight = 2160
            }
          #endif
          #if os(iOS)
          link.safe = insets
          #endif
          link.resize(geo.size, density)
          #if FIXTURE && targetEnvironment(simulator)
            // As if chosen from the list: a paired Windows computer with this name.
            if let name = argument("--named") {
              var pc = Computer(id: link.address, address: link.address, name: name)
              pc.windows = true
              link.selected = pc
            }
            // network_test.sh: the device moves to another network.
            if let t = argument("--moved-after").flatMap(Double.init) {
              DispatchQueue.main.asyncAfter(deadline: .now() + t) { link.lock.withLock { link.networkMoved = true } }
            }
            // address_test.sh: a dead paired address, then one that answers.
            if let other = argument("--announced") {
              link.announced = other
              link.candidates = [other, link.address]
            }
          #endif
          link.connectAsPerson()
          #if FIXTURE && targetEnvironment(simulator)
            // takeover_test.sh: report each offer and take it a second later.
            if CommandLine.arguments.contains("--takeover-test") {
              func say(_ line: String) { FileHandle.standardError.write(Data("takeover-test \(line)\n".utf8)) }
              link.takeoverOffered = { showing in
                say("offered \(showing ? "stream" : "list") \(link.lostAction)")
                DispatchQueue.main.asyncAfter(deadline: .now() + 1) { link.lostChosen() }
              }
            }
          #endif
          #if FIXTURE && targetEnvironment(simulator)
            if ["127.0.0.1", "127.0.0.1:49771", "127.0.0.1:49785", "127.0.0.1:49861", "127.0.0.1:52417", "127.0.0.1:52499"].contains(
              link.address)
            {
              func later(_ t: Double, _ work: @escaping () -> Void) {
                DispatchQueue.main.asyncAfter(deadline: .now() + t, execute: work)
              }
              // duo_dictation_test.sh: "3:dictate,16.2:key8,29.5:end", times
              // from the session's start; the voice is the audio fixture.
              #if os(iOS)
              if let script = argument("--dictation-script") {
                func say(_ line: String) {
                  FileHandle.standardError.write(Data("\ndictation-test \(Int(Date().timeIntervalSince1970 * 1000)) \(line)\n".utf8))
                }
                DictationWatch.keep = [
                  link.dictation.$caption.removeDuplicates().sink { say("caption \($0)") },
                  link.dictation.$listening.removeDuplicates().sink { say("listening \($0)") },
                  link.dictation.notice.sink { say("notice \($0)") },
                ]
                for step in script.split(separator: ",") {
                  let parts = step.split(separator: ":")
                  guard parts.count == 2, let t = Double(parts[0]) else { continue }
                  let what = String(parts[1])
                  later(t) {
                    say("do \(what)")
                    if what == "dictate" { link.dictate() }
                    else if what == "end" { link.disconnect() }
                    else if what.hasPrefix("key"), let k = UInt16(what.dropFirst(3)) { link.key(k) }
                  }
                }
              }
              #endif
              if let seconds = argument("--disconnect-after").flatMap(Double.init) {
                later(seconds) { link.disconnect() }
              }
              if let seconds = argument("--drop-after").flatMap(Double.init) {
                later(seconds) {
                  link.stop(drain: false)
                  link.active = false
                  link.connect()
                }
              }
              if CommandLine.arguments.contains("--reading-test") {
                later(2.25) {
                  link.send(
                    Action(kind: 1, x: 0, y: 8, phase: 0, momentum: 0, key: 0, modifiers: 0, input_seq: 0))
                }
              }
              #if os(iOS)
              if CommandLine.arguments.contains("--geometry-test") {
                // Exercise both display sizes when only the outer surface is visible.
                let inner = CGSize(width: 669, height: 951)
                later(5) { link.resize(inner, 3) }
                later(10) { link.posture(true) }
                later(15) { link.posture(false) }
                later(20) { link.resize(geo.size, density) }
              }
              if CommandLine.arguments.contains("--keyboard-test") { later(3) { keyboard = true } }
              // Open the controls, then the keyboard from the panel's button.
              if CommandLine.arguments.contains("--panel-keyboard-test") {
                later(2.5) { link.toggleControls.send() }
                later(3) { NotificationCenter.default.post(name: .init("TestKeyboardButton"), object: nil) }
              }
              if CommandLine.arguments.contains("--burst-test") {
                later(4) { link.keys?.insertText("First burst") }
                later(7) { link.keys?.insertText(" and second.") }
              }
              if let seconds = argument("--rotate-after").flatMap(Double.init) {
                later(seconds) {
                  keyboard = false
                  let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
                  scene?.requestGeometryUpdate(
                    .iOS(
                      interfaceOrientations: geo.size.width < geo.size.height
                        ? .landscapeRight : .portrait))
                }
              }
              #endif
            }
            #if os(iOS)
            // For hosts/mac/input-trial.sh: taps at known places of the view.
            if link.address == "127.0.0.1:49785" && CommandLine.arguments.contains("--tap-test") {
              for (i, at) in [(0.3, 0.3), (0.7, 0.4), (0.5, 0.5), (0.35, 0.65), (0.65, 0.7)].enumerated() {
                DispatchQueue.main.asyncAfter(deadline: .now() + 8 + Double(i) * 4) {
                  guard let s = link.surface else { return }
                  let p = CGPoint(x: s.bounds.width * at.0, y: s.bounds.height * at.1)
                  let inside = s.position(p)
                  if inside { s.action(2) }
                  let on = s.convert(p, to: nil)
                  FileHandle.standardError.write(Data("tap,\(on.x),\(on.y),\(inside),\(s.window?.bounds.width ?? 0)\n".utf8))
                }
              }
            }
            #endif
            if link.address == "127.0.0.1:49785" && CommandLine.arguments.contains("--gesture-test") {
              let events: [(Int32, Int32, Int32, Int32)] = [
                (1, 24, 0, 0), (2, 0, 0, 0), (3, 0, 1, 0), (3, -30, 2, 0), (3, 0, 4, 0),
                (3, -15, 0, 1), (3, -10, 0, 2), (3, 0, 0, 3),
              ]
              let delay = CommandLine.arguments.contains("--relay-test") ? 7.0 : 5.0
              for (i, e) in events.enumerated() {
                DispatchQueue.main.asyncAfter(deadline: .now() + delay + Double(i) / 15) {
                  link.send(
                    Action(kind: e.0, x: 0, y: e.1, phase: e.2, momentum: e.3, key: 0, modifiers: 0, input_seq: 0)
                  )
                }
              }
            }
            if link.address == "127.0.0.1" && CommandLine.arguments.contains("--type-test") {
              for (i, c) in "A local typing test. A second line of plain text.".utf16.enumerated() {
                DispatchQueue.main.asyncAfter(deadline: .now() + 2 + Double(i) / 8) {
                  link.key(c)
                }
              }
            }
          #endif
        }
      }
    }
  }
  var body: some View {
    GeometryReader { safe in
      content(safe.safeAreaInsets).ignoresSafeArea()
    }.ignoresSafeArea(.keyboard).preferredColorScheme(.dark)
      #if os(iOS)
      // The battery page's readings, kept on the phone by builds before 2026-12-24.
      .onAppear { UserDefaults.standard.removeObject(forKey: "batteryHistory") }
      .onReceive(
        NotificationCenter.default.publisher(for: UIResponder.keyboardWillChangeFrameNotification)
      ) { note in
        keyboardDuration = note.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? Double ?? 0.25
        link.keyboardFrame =
          (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect) ?? .null
        covered = link.keyboardFrame.height
      }
      .onReceive(
        NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)
      ) { note in
        keyboardDuration = note.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? Double ?? 0.25
        link.keyboardFrame = .null
        covered = 0
      }
      .statusBarHidden(link.active)
      .defersSystemGestures(on: link.active ? .all : [])
      .persistentSystemOverlays(link.active ? .hidden : .automatic)
      #endif
      .onChange(of: phase) {
        if phase == .active {
          link.audio.foreground()
          #if os(iOS)
          link.back()
          #endif
        }
        if phase != .active {
          link.mouseButtonsUp()
          link.surface?.cancelInput()
          link.keysUp()
          #if os(iOS)
          link.asked = true  // iOS's question before a paste does this too.
          #endif
        }
        #if !os(tvOS)
        link.pauseControllers(phase != .active)
        link.dictation.seen = phase == .active
        #endif
        if phase == .background && link.desired {
          wasShowing = link.active && !link.lost
          link.suspend()
          // This tells the host at once, so a busy answer on return means
          // another device: no grace. Only if a session of ours was there.
          link.leftCleanly = wasShowing
        }
        if phase == .active && link.suspended {
          link.resume(wasShowing: wasShowing)
        }
      }
  }
}

#endif

#if FIXTURE && targetEnvironment(simulator)
/// Writes the window's size and safe area to Documents/geometry.txt for the
/// control-placement table.
enum Geometry {
  nonisolated(unsafe) static var last = ""
  static func note(_ size: CGSize, _ insets: EdgeInsets, _ half: Bool) {
    let line = "\(Int(size.width))x\(Int(size.height)) top \(Int(insets.top)) bottom \(Int(insets.bottom)) left \(Int(insets.leading)) right \(Int(insets.trailing)) half \(half)\n"
    guard line != last else { return }
    last = line
    let url = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("geometry.txt")
    if let h = try? FileHandle(forWritingTo: url) { h.seekToEndOfFile(); h.write(Data(line.utf8)) } else { try? Data(line.utf8).write(to: url) }
  }
}
#endif

#if FIXTURE && targetEnvironment(simulator)
enum DictationWatch { nonisolated(unsafe) static var keep: [AnyCancellable] = [] }
#endif

#if os(iOS) || os(tvOS)
/// A mouse paired with an iPad, the Duo or the Apple TV, through the game
/// controller framework: every button goes down and up by itself, several at
/// once, side buttons included (0 left, 1 right, 2 middle, 3 back, 4 forward).
/// On iOS the left button is a touch already; on tvOS nothing else hears the
/// mouse, so it also moves the pointer.
extension Link {
  private nonisolated(unsafe) static var mice = Set<ObjectIdentifier>()
  private nonisolated(unsafe) static var held: UInt16 = 0
  private nonisolated(unsafe) static var beat: Timer?
  private nonisolated(unsafe) static var watching = false
  @MainActor func watchMouseOnce() {
    guard !Self.watching else { return }
    Self.watching = true
    watchMouse()
  }
  @MainActor func watchMouse() {
    for m in GCMouse.mice() { attach(m) }
    NotificationCenter.default.addObserver(forName: .GCMouseDidConnect, object: nil, queue: .main) { [weak self] n in
      guard let m = n.object as? GCMouse else { return }
      MainActor.assumeIsolated { self?.attach(m) }
    }
  }
  @MainActor private func attach(_ m: GCMouse) {
    guard Self.mice.insert(ObjectIdentifier(m)).inserted, let input = m.mouseInput else { return }
    var buttons: [(GCControllerButtonInput?, UInt16)] = [(input.rightButton, 1), (input.middleButton, 2)]
    for (i, b) in (input.auxiliaryButtons ?? []).prefix(2).enumerated() { buttons.append((b, UInt16(3 + i))) }
    #if os(tvOS)
    buttons.append((input.leftButton, 0))
    input.mouseMovedHandler = { [weak self] _, x, y in
      guard let self, self.active, !self.controlsOpen, !self.lost, x != 0 || y != 0 else { return }
      self.send(Action(kind: 1, x: Int32(x.rounded()), y: Int32(-y.rounded()), phase: 0, momentum: 0, key: 0, modifiers: 0, input_seq: 0))
    }
    #endif
    for (b, key) in buttons {
      b?.pressedChangedHandler = { [weak self] _, _, pressed in
        DispatchQueue.main.async { self?.mouseButton(key, down: pressed) }
      }
    }
  }
  /// A host without side buttons drops 3 and 4 in live_input (the
  /// mouse_buttons feature). The host lets go of a button after 2 s without
  /// any message, so a small move of nothing goes out while any is down.
  @MainActor func mouseButton(_ key: UInt16, down: Bool) {
    #if os(tvOS)
    if down && (controlsOpen || lost) { return }
    #endif
    guard active, (Self.held >> key & 1 != 0) != down else { return }
    Self.held ^= 1 << key
    send(Action(kind: down ? 6 : 7, x: 0, y: 0, phase: 0, momentum: 0, key: key, modifiers: 0, input_seq: 0))
    #if FIXTURE
    FileHandle.standardError.write(Data("button,\(key),\(down ? 1 : 0)\n".utf8))
    #endif
    if Self.held == 0 { Self.beat?.invalidate(); Self.beat = nil }
    else if Self.beat == nil {
      Self.beat = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
        self?.send(Action(kind: 1, x: 0, y: 0, phase: 0, momentum: 0, key: 0, modifiers: 0, input_seq: 0))
      }
    }
  }
  /// The host let go of everything when the session ended.
  @MainActor func mouseSessionEnded() {
    Self.held = 0
    Self.beat?.invalidate()
    Self.beat = nil
  }
  /// The app left the screen or the session ended: every button goes up.
  @MainActor func mouseButtonsUp() {
    for key in UInt16(0)..<5 where Self.held >> key & 1 != 0 { mouseButton(key, down: false) }
  }
}
#endif

#if FIXTURE && targetEnvironment(simulator)
/// The picture in pictures of the app: tmp/desk.png if there is one.
struct ExampleDesktop: View {
  private static let desk = UIImage(contentsOfFile: NSTemporaryDirectory() + "desk.png")
  var body: some View {
    if let desk = Self.desk {
      Color.clear.overlay(alignment: .top) { Image(uiImage: desk).resizable().scaledToFill() }.clipped()
    } else {
      LinearGradient(colors: [Color(white: 0.55), Color(white: 0.3)], startPoint: .top, endPoint: .bottom)
    }
  }
}
#endif
