import CoreBluetooth
import Foundation

// The system treats both Steam Controllers as a keyboard and mouse, so
// GameController never lists them. Valve's Bluetooth service carries the full report.
// Layout and commands follow SDL's SDL_hidapi_steam.c, SDL_hidapi_steam_triton.c and ios/hid.m
// (zlib licence); reconnecting follows Punktfunk's Sc2BleLink (MIT/Apache).
final class SteamPad: NSObject {
  static let shared = SteamPad()

  enum Report: UInt8 {
    case classic = 0x03, v45 = 0x45, v47 = 0x47

    var input: CBUUID {
      switch self {
      case .classic: SteamPad.id(0x33)
      case .v45: SteamPad.id(0x7A)
      case .v47: SteamPad.id(0x7C)
      }
    }

    static func preferred(in ids: [CBUUID]) -> Report? {
      [.v47, .v45, .classic].first { ids.contains($0.input) }
    }
  }

  // One state report, without its id: sequence, buttons, triggers, sticks, pads, motion.
  struct State: Equatable {
    var classic = false
    var buttons: UInt32 = 0
    var triggers = SIMD2<Int16>()  // 0...32767
    var left = SIMD2<Int16>(), right = SIMD2<Int16>()  // up is positive
    var leftPad = SIMD2<Int16>(), rightPad = SIMD2<Int16>()
    var pressure = SIMD2<UInt16>()
    var accel = SIMD3<Int16>(), gyro = SIMD3<Int16>()

    init(classic: Bool = false) { self.classic = classic }
    init?(_ b: Data, report: Report) {
      guard report != .classic, b.count == 45 else { return nil }
      let b = [UInt8](b)
      func u(_ i: Int) -> UInt16 { UInt16(b[i]) | UInt16(b[i + 1]) << 8 }
      func s(_ i: Int) -> Int16 { Int16(bitPattern: u(i)) }
      buttons = UInt32(u(1)) | UInt32(u(3)) << 16
      triggers = [max(0, s(5)), max(0, s(7))]
      left = [s(9), s(11)]
      right = [s(13), s(15)]
      // 0x47 moves two bytes of clock ahead of the pads.
      let pad = report == .v47 ? 19 : 17
      leftPad = [s(pad), s(pad + 2)]
      rightPad = [s(pad + 6), s(pad + 8)]
      pressure = [u(pad + 4), u(pad + 10)]
      accel = [s(33), s(35), s(37)]
      gyro = [s(39), s(41), s(43)]
    }

    // In the order of Pad.buttons.
    static let names: [(bit: UInt32, name: String)] = [
      (0x1, "A"), (0x2, "B"), (0x4, "X"), (0x8, "Y"), (0x80000, "L1"), (0x200, "R1"),
      (0x8000, "L3"), (0x20, "R3"), (0x2000, "Up"), (0x400, "Down"), (0x1000, "Left"), // English
      (0x800, "Right"), (0x40, "Menu"), (0x4000, "View"), (0x10000, "Steam"), // English
      (0x10, "Quick Access"), (0x20000, "L4"), (0x40000, "L5"), (0x80, "R4"), (0x100, "R5"), // English
      (0x4000000, "Left pad click"), (0x400000, "Right pad click"), (0x2000000, "Left pad touch"), // English
      (0x200000, "Right pad touch"), (0x8000000, "L2 click"), (0x800000, "R2 click"), // English
      (0x1000000, "Left stick touch"), (0x100000, "Right stick touch"), // English
      (0x20000000, "Left grip touch"), (0x10000000, "Right grip touch"), // English
    ]
    static let menu: UInt32 = 0x40

    var pad: Pad {
      // From the middle and up to the top left and down; pressure ends at 32768.
      func finger(_ at: SIMD2<Int16>, _ weight: UInt16) -> (UInt16, UInt16, UInt16) {
        (UInt16(Int(at.x) + 32768), UInt16(32767 - Int(at.y)), UInt16(min(Int(weight) * 2, 65535)))
      }
      // The sensors' y points away from the player and z up. 16384 is 1 g here.
      func turned(_ v: SIMD3<Int16>, _ scale: Int) -> (Int16, Int16, Int16) {
        (Int16(Int(v.x) / scale), Int16(Int(v.z) / scale), Int16(clamping: -Int(v.y) / scale))
      }
      var p = Pad()
      p.caps = classic ? 3 : 7
      p.kind = 3
      for (i, button) in Self.names.enumerated() where buttons & button.bit != 0 { p.buttons |= 1 << i }
      (p.lx, p.ly, p.rx, p.ry) = (left.x, left.y, right.x, right.y)
      (p.lt, p.rt) = (UInt8(triggers.x >> 7), UInt8(triggers.y >> 7))
      p.touch = (finger(leftPad, pressure.x), finger(rightPad, pressure.y))
      p.accel = turned(accel, 2)
      p.gyro = turned(gyro, 1)
      return p
    }
  }

  struct Classic {
    private var message = [UInt8]()
    private var last = State(classic: true)
    // Classic bit to Pad button. The firmware's d-pad duplicates the left pad.
    private static let mapping = [
      25, 24, 5, 4, 3, 1, 2, 0, -1, -1, -1, -1, 13, 14, 12, 16, 18, 20, 21, 22, 23, -1, 6,
    ]

    static func packet(_ bytes: [UInt8]) -> Data {
      Data([0xC0] + bytes + Array(repeating: 0, count: 18 - bytes.count))
    }

    static func commands(lizard: Bool) -> [Data] {
      let settings: [UInt8] = lizard ? [0x87, 3, 8, 0, 0]
        : [0x87, 12, 49, 2, 0, 7, 7, 0, 8, 7, 0, 24, 0, 0]
      return [[lizard ? 0x85 : 0x81], [0x8E, 0], settings].map(packet)
    }

    mutating func read(_ data: Data) -> State? {
      guard data.count == 19 || (data.count == 20 && data.first == 0x03) else {
        message.removeAll(keepingCapacity: true)
        return nil
      }
      let segment = data.suffix(19)
      let header = segment[segment.startIndex]
      guard header & 0x80 != 0 else { return nil }
      let number = Int(header & 7)
      if number * 18 != message.count {
        message.removeAll(keepingCapacity: true)
        if number != 0 { return nil }
      }
      message.append(contentsOf: segment.dropFirst())
      guard header & 0x40 != 0 else { return nil }
      defer { message.removeAll(keepingCapacity: true) }
      return decode()
    }

    private mutating func decode() -> State? {
      guard message[0] & 15 == 4 else { return nil }
      let mask = Int(message[0] & 0xF0) | Int(message[1]) << 8
      var next = last
      var i = 2
      func axis(_ i: Int) -> Int16 {
        Int16(bitPattern: UInt16(message[i]) | UInt16(message[i + 1]) << 8)
      }
      func trigger(_ v: Int) -> Int16 { Int16(clamping: (v << 7 | v) * 32767 / 26000) }
      func pad(_ angle: Double) -> SIMD2<Int16> {
        let x = Double(axis(i)), y = Double(axis(i + 2))
        return [Int16(clamping: Int(cos(angle) * x - sin(angle) * y)),
                Int16(clamping: Int(sin(angle) * x + cos(angle) * y))]
      }
      for (bit, size) in [3, 2, 3, 4, 4, 4, 6, 6, 8].enumerated() {
        let chunk = 0x10 << bit
        guard mask & chunk != 0 else { continue }
        guard i + size <= message.count else { return nil }
        switch chunk {
        case 0x10:
          let buttons = Int(message[i]) | Int(message[i + 1]) << 8 | Int(message[i + 2]) << 16
          next.buttons = 0
          for (bit, index) in Self.mapping.enumerated() where index >= 0 && buttons & (1 << bit) != 0 {
            next.buttons |= State.names[index].bit
          }
        case 0x20: next.triggers = [trigger(Int(message[i])), trigger(Int(message[i + 1]))]
        case 0x80: next.left = [axis(i), axis(i + 2)]
        case 0x100: next.leftPad = pad(-.pi / 12)
        case 0x200: next.rightPad = pad(.pi / 12)
        default: break
        }
        i += size
      }
      last = next
      if next.buttons & State.names[22].bit == 0 { next.leftPad = .zero }
      if next.buttons & State.names[23].bit == 0 { next.rightPad = .zero }
      return next
    }
  }

  struct Feedback {
    private var down: UInt8 = 0
    private var travel: Int32?

    mutating func reports(_ actions: [Action], _ state: State, pending: Int = 0) -> [Data] {
      var reports = [Data]()
      var tick = false
      for a in actions {
        switch a.kind {
        case 6, 7:
          guard !state.classic else { continue }
          // Mouse button 0 is the right pad. Assume MsgTriggerHaptic's L=1, R=2.
          let i = a.key == 0 ? 1 : 0
          let side: UInt8 = 1 << i
          if a.kind == 6 {
            down &= ~side
            let click = state.buttons & State.names[20 + i].bit != 0
            let touch = state.buttons & State.names[22 + i].bit != 0
            guard state.triggers[i] >> 7 <= 120, click || (touch && state.pressure[i] > 3000) else { continue }
            down |= side
          } else {
            guard down & side != 0 else { continue }
            down &= ~side
          }
          reports.append(Data([0x82, side, 2, a.kind == 6 ? 0 : UInt8(bitPattern: -6)]))
        case 3:
          let stick = hypot(Double(state.left.x), Double(state.left.y)) > 0.2 * 32767
          if a.phase != 2 || stick { travel = nil }
          guard a.phase == 2, !stick else { continue }
          // After lift only an existing pad scroll can keep ticking.
          guard travel != nil || state.buttons & State.names[22].bit != 0 else { continue }
          let distance = (travel ?? 0) + a.x + a.y
          travel = distance % 40
          if abs(distance) >= 40 { tick = true }
        default: break
        }
      }
      if tick && pending == 0 {
        reports.append(state.classic ? Classic.packet([0x8F, 8, 1, 0x90, 1, 0, 0, 1])
          : Data([0x82, 1, 1, UInt8(bitPattern: -6)]))
      }
      return reports
    }
  }

  static func game(_ p: Pad) -> Pad {
    var p = p
    p.kind = 1
    if p.buttons & (1 << 23) != 0 {
      p.rx = Int16(Int(p.touch.1.0) - 32768)
      p.ry = Int16(32767 - Int(p.touch.1.1))
    }
    if p.buttons & (1 << 21) != 0 { p.buttons |= 1 << 7 }
    let left: UInt32 = 1 << 20 | 1 << 22
    if p.buttons & left == left {
      let x = Double(p.touch.0.0) - 32768, y = 32767 - Double(p.touch.0.1)
      if x * x + y * y >= 6000 * 6000 {
        let slope = tan(Double.pi / 8)
        if abs(y) > abs(x) * slope { p.buttons |= 1 << (y > 0 ? 8 : 9) }
        if abs(x) > abs(y) * slope { p.buttons |= 1 << (x < 0 ? 10 : 11) }
      }
    }
    p.buttons &= ~(0xF << 20)
    p.touch = ((0, 0, 0), (0, 0, 0))
    return p
  }

  private static func id(_ byte: UInt8) -> CBUUID {
    CBUUID(string: String(format: "100F6C%02X-1735-4313-B402-38567131E5F3", byte))
  }
  private static let service = id(0x32), command = id(0x34), motors = id(0xB5)

  enum Status: Equatable {
    case notAsked, refused, bluetoothOff, looking, connecting, unreadable, reading(motors: Bool)
  }

  private let queue = DispatchQueue(label: "laminar.steam-pad", qos: .userInteractive)
  private let lock = NSLock()
  private var phase: Status = .notAsked
  private var latest: State?
  private var received = 0
  private var resting = false
  // Below: only on queue.
  private var central: CBCentralManager?
  private var device: CBPeripheral?
  private var parts: [CBUUID: CBCharacteristic] = [:]
  private var input: (part: CBCharacteristic, report: Report)?
  private var classic = Classic()
  private var feedback = Feedback()
  private var pending = 0
  private var timeout: DispatchSourceTimer?
  private var keep: DispatchSourceTimer?
  private var shake: DispatchSourceTimer?
  private var users = 0

  // Never ask from inside a stream. The Controllers screen asks the first time.
  static var allowed: Bool { CBManager.authorization == .allowedAlways }

  private func step(_ next: Status) {
    guard phase != next else { return }
    lock.withLock {
      phase = next
      if case .reading = next { return }
      latest = nil
    }
  }

  /// The controller's current state, or nil without one.
  var state: State? { lock.withLock { latest } }
  var menuState: State? { lock.withLock { resting ? latest : nil } }
  var snapshot: (status: Status, state: State?, reports: Int) {
    lock.withLock { (phase, latest, received) }
  }

  // Calls balance: the menus, controller test and stream can each hold it.
  func start() {
    #if targetEnvironment(simulator)
    // No radio here, and asking for one could prompt on the Mac. Show a sample.
    #if FIXTURE
    var sample = [UInt8](repeating: 0, count: 45)
    sample[1] = 0x21
    sample[10] = 0x40
    let state = State(Data(sample), report: .v47)
    queue.async { [self] in
      lock.withLock { latest = state }
      step(.reading(motors: false))
    }
    #endif
    return
    #else
    queue.async { [self] in
      users += 1
      if central == nil { central = CBCentralManager(delegate: self, queue: queue) }
      else if phase == .unreadable, let device { discover(device) }
      else if users == 1, input?.report == .classic, case .reading = phase {
        // A new start during stop's delay keeps the connection.
        settings(lizard: resting)
      }
    }
    #endif
  }
  func stop() {
    #if !targetEnvironment(simulator)
    queue.async { [self] in
      users -= 1
      guard users == 0, let central else { return }
      resting = true
      rumble(0, 0, 1)
      settings(lizard: true)
      // Hand the keyboard and mouse back before letting go of the connection.
      queue.asyncAfter(deadline: .now() + 0.15) { [self] in
        guard users == 0, central === self.central else { return }
        if let device, central.state == .poweredOn { central.cancelPeripheralConnection(device) }
        if central.state == .poweredOn { central.stopScan() }
        self.central = nil
        lost(.notAsked)
      }
    }
    #endif
  }
  /// While a menu is open the controller drives the system's focus again.
  func rest(_ on: Bool) {
    queue.async { [self] in
      guard resting != on else { return }
      lock.withLock { resting = on }
      if on { feedback = Feedback() }
      if keep != nil || (input?.report == .classic && phase == .reading(motors: false)) {
        settings(lizard: on)
      }
    }
  }
  /// The controller stops by itself after about
  /// 50 ms, so repeat until the time is up.
  func pulse(strength: UInt8, ms: Int) { pulse(low: strength, high: strength, ms: ms) }
  func pulse(low: UInt8, high: UInt8, ms: Int) {
    queue.async { [self] in rumble(low, high, ms) }
  }
  /// A haptic report that Steam wrote to the computer's copy of this controller.
  /// Each report has a characteristic of its own.
  func haptic(_ report: Data) {
    queue.async { [self] in sendHaptic(report) }
  }
  private func sendHaptic(_ report: Data) {
    guard input?.report != .classic else { return }
    guard let kind = report.first, (0x80...0x85).contains(kind) else { return }
    write(report.dropFirst(), Self.id(kind + 0x35), acknowledged: false)
  }
  func desktop(_ actions: [Action], _ state: State) {
    guard actions.contains(where: { $0.kind == 3 || $0.kind == 6 || $0.kind == 7 }) else { return }
    queue.async { [self] in
      guard !resting, let input, (input.report == .classic) == state.classic else { return }
      for report in feedback.reports(actions, state, pending: pending) {
        if state.classic {
          guard parts[Self.command]?.properties.contains(.write) == true else { return }
          write(report, Self.command, acknowledged: true)
        } else { sendHaptic(report) }
      }
    }
  }

  private func rumble(_ low: UInt8, _ high: UInt8, _ ms: Int) {
    shake?.cancel()
    shake = nil
    guard input?.report != .classic else { return }
    // Two 16-bit speeds, both halves alike.
    let report = Data([0, 0, 0, low, low, 0, high, high, 0])
    write(report, Self.motors, acknowledged: false)
    guard low > 0 || high > 0 else { return }
    let end = DispatchTime.now() + .milliseconds(ms)
    let timer = DispatchSource.makeTimerSource(queue: queue)
    timer.schedule(deadline: .now() + .milliseconds(40), repeating: .milliseconds(40))
    timer.setEventHandler { [weak self] in
      guard let self else { return }
      if DispatchTime.now() >= end { return rumble(0, 0, 0) }
      write(report, Self.motors, acknowledged: false)
    }
    timer.resume()
    shake = timer
  }
  private func settings(lizard: Bool) {
    if input?.report == .classic {
      guard parts[Self.command]?.properties.contains(.write) == true else { return }
      for command in Classic.commands(lizard: lizard) {
        write(command, Self.command, acknowledged: true)
      }
      return
    }
    // Settings: 9 is the built-in keyboard and mouse, 48 the motion sensors.
    var b = [UInt8](repeating: 0, count: 63)
    b.replaceSubrange(0..<8, with: [0x87, 6, 9, lizard ? 1 : 0, 0, 48, lizard ? 0 : 0x18, 0])
    write(Data(b), Self.command, acknowledged: true)
  }
  private func write(_ data: Data, _ id: CBUUID, acknowledged: Bool) {
    guard let device, let part = parts[id], device.state == .connected else { return }
    let ack = acknowledged ? part.properties.contains(.write) : !part.properties.contains(.writeWithoutResponse)
    // A full buffer would drop it silently, and the next repeat is 40 ms away.
    if !ack && !device.canSendWriteWithoutResponse { return }
    if ack && id == Self.command && input?.report == .classic { pending += 1 }
    device.writeValue(data, for: part, type: ack ? .withResponse : .withoutResponse)
  }
  private func clear() {
    timeout?.cancel()
    timeout = nil
    keep?.cancel()
    keep = nil
    shake?.cancel()
    shake = nil
    parts = [:]
    input = nil
    classic = Classic()
    feedback = Feedback()
    pending = 0
  }
  private func lost(_ next: Status) {
    clear()
    device = nil
    step(next)
  }
  private func unreadable() {
    settings(lizard: true)
    clear()
    // Hold the connection until a disconnect or another start.
    step(.unreadable)
  }
  // A paired controller that wakes connects to the system without advertising,
  // so look at the connected devices every two seconds as well as scanning.
  private func find() {
    guard let central, central.state == .poweredOn, device == nil else { return }
    step(.looking)
    let known = central.retrieveConnectedPeripherals(withServices: [Self.service, CBUUID(string: "180A")])
    if let match = known.first(where: { $0.name?.hasPrefix("Steam") == true }) { return connect(match) }
    if !central.isScanning { central.scanForPeripherals(withServices: [Self.service]) }
    queue.asyncAfter(deadline: .now() + 2) { [weak self] in
      if self?.central === central { self?.find() }
    }
  }
  private func connect(_ found: CBPeripheral) {
    step(.connecting)
    device = found
    found.delegate = self
    central?.stopScan()
    central?.connect(found)
  }
  private func discover(_ found: CBPeripheral) {
    step(.connecting)
    let timer = DispatchSource.makeTimerSource(queue: queue)
    timer.schedule(deadline: .now() + 5)
    timer.setEventHandler { [weak self] in self?.unreadable() }
    timer.resume()
    timeout = timer
    found.discoverServices([Self.service])
  }
}

extension SteamPad: CBCentralManagerDelegate, CBPeripheralDelegate {
  func centralManagerDidUpdateState(_ central: CBCentralManager) {
    guard central === self.central else { return }
    switch central.state {
    case .poweredOn: find()
    case .poweredOff, .unsupported: lost(.bluetoothOff)
    default:
      lost([.denied, .restricted].contains(CBManager.authorization) ? .refused : .notAsked)
    }
  }
  func centralManager(_ central: CBCentralManager, didDiscover found: CBPeripheral,
    advertisementData: [String: Any], rssi: NSNumber) {
    if central === self.central && device == nil { connect(found) }
  }
  func centralManager(_ central: CBCentralManager, didConnect found: CBPeripheral) {
    if central === self.central && found === device { discover(found) }
  }
  func centralManager(_ central: CBCentralManager, didFailToConnect found: CBPeripheral, error: Error?) {
    guard central === self.central, found === device else { return }
    lost(.looking)
    // Not at once: a controller that refuses would keep the radio busy.
    queue.asyncAfter(deadline: .now() + 2) { [weak self] in self?.find() }
  }
  func centralManager(_ central: CBCentralManager, didDisconnectPeripheral found: CBPeripheral, error: Error?) {
    guard central === self.central, found === device else { return }
    lost(.looking)
    find()
  }
  func peripheral(_ found: CBPeripheral, didDiscoverServices error: Error?) {
    guard found === device, phase == .connecting else { return }
    guard error == nil, let service = found.services?.first(where: { $0.uuid == Self.service }) else {
      return unreadable()
    }
    found.discoverCharacteristics(nil, for: service)
  }
  func peripheral(_ found: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
    guard found === device, phase == .connecting, service.uuid == Self.service, input == nil else { return }
    for part in service.characteristics ?? [] { parts[part.uuid] = part }
    guard let report = Report.preferred(in: Array(parts.keys)),
      let part = parts[report.input] else { return unreadable() }
    input = (part, report)
    guard error == nil else { return unreadable() }
    found.setNotifyValue(true, for: part)
  }
  func peripheral(_ found: CBPeripheral, didUpdateNotificationStateFor part: CBCharacteristic, error: Error?) {
    guard found === device, part === input?.part else { return }
    guard error == nil, part.isNotifying else { return unreadable() }
    if input?.report == .classic {
      guard phase == .connecting else { return }
      if users > 0 { settings(lizard: resting) }
      // An idle classic may never send a first report.
      lock.withLock { if latest == nil { latest = State(classic: true) } }
      return reading(motors: false)
    }
    guard keep == nil else { return }
    if resting { settings(lizard: true) }
    // The controller goes back to keyboard and mouse a few seconds after the last command.
    let timer = DispatchSource.makeTimerSource(queue: queue)
    timer.schedule(deadline: .now(), repeating: 3)
    timer.setEventHandler { [weak self] in
      if let self, users > 0, !resting { settings(lizard: false) }
    }
    timer.resume()
    keep = timer
  }
  func peripheral(_ found: CBPeripheral, didWriteValueFor part: CBCharacteristic, error: Error?) {
    if found === device, part === parts[Self.command], pending > 0 { pending -= 1 }
  }
  func peripheral(_ found: CBPeripheral, didUpdateValueFor part: CBCharacteristic, error: Error?) {
    guard found === device, let input, part === input.part, error == nil, let data = part.value else { return }
    let state = input.report == .classic ? classic.read(data) : State(data, report: input.report)
    guard let state else { return }
    lock.withLock {
      latest = state
      received += 1
    }
    if phase == .connecting && input.report != .classic { reading(motors: parts[Self.motors] != nil) }
  }
  private func reading(motors: Bool) {
    timeout?.cancel()
    timeout = nil
    step(.reading(motors: motors))
  }
}
