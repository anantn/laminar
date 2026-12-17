import CoreBluetooth
import Foundation

// The 2026 Steam Controller paired with this device over Bluetooth. The system
// treats it as a keyboard and mouse, so GameController never lists it. Valve's
// own Bluetooth service carries the full report beside that.
// Layout and commands follow SDL's SDL_hidapi_steam_triton.c and ios/hid.m
// (zlib licence); reconnecting follows Punktfunk's Sc2BleLink (MIT/Apache).
final class SteamPad: NSObject {
  static let shared = SteamPad()

  // One state report, without its id: sequence, buttons, triggers, sticks, pads, motion.
  struct State: Equatable {
    var buttons: UInt32 = 0
    var triggers = SIMD2<Int16>()  // 0...32767
    var left = SIMD2<Int16>(), right = SIMD2<Int16>()  // up is positive
    var leftPad = SIMD2<Int16>(), rightPad = SIMD2<Int16>()
    var pressure = SIMD2<UInt16>()
    var accel = SIMD3<Int16>(), gyro = SIMD3<Int16>()

    init() {}
    init?(_ b: Data) {
      guard b.count >= 45 else { return nil }
      let b = [UInt8](b)
      func u(_ i: Int) -> UInt16 { UInt16(b[i]) | UInt16(b[i + 1]) << 8 }
      func s(_ i: Int) -> Int16 { Int16(bitPattern: u(i)) }
      buttons = UInt32(u(1)) | UInt32(u(3)) << 16
      triggers = [max(0, s(5)), max(0, s(7))]
      left = [s(9), s(11)]
      right = [s(13), s(15)]
      leftPad = [s(17), s(19)]
      rightPad = [s(23), s(25)]
      pressure = [u(21), u(27)]
      // A 32-bit clock at 29 comes first.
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
      p.caps = 7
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

  private static func id(_ byte: UInt8) -> CBUUID {
    CBUUID(string: String(format: "100F6C%02X-1735-4313-B402-38567131E5F3", byte))
  }
  private static let service = id(0x32), input = id(0x7A), command = id(0x34), motors = id(0xB5)

  private let queue = DispatchQueue(label: "laminar.steam-pad", qos: .userInteractive)
  private let lock = NSLock()
  private var latest: State?
  private var received = 0
  // Below: only on queue.
  private var central: CBCentralManager?
  private var device: CBPeripheral?
  private var parts: [CBUUID: CBCharacteristic] = [:]
  private var keep: DispatchSourceTimer?
  private var shake: DispatchSourceTimer?
  private var users = 0
  private var resting = false

  // Never ask from inside a stream. The Controllers screen asks the first time.
  static var allowed: Bool { CBManager.authorization == .allowedAlways }
  static var refused: Bool { [.denied, .restricted].contains(CBManager.authorization) }

  /// The controller's current state, or nil without one.
  var state: State? { lock.withLock { latest } }
  /// Reports received since the start, to measure the rate.
  var reports: Int { lock.withLock { received } }

  // Calls balance: the screen and the stream can both hold it.
  func start() {
    #if targetEnvironment(simulator)
    // No radio here, and asking for one could prompt on the Mac. Show a sample.
    #if FIXTURE
    var sample = [UInt8](repeating: 0, count: 45)
    sample[1] = 0x21
    sample[10] = 0x40
    lock.withLock { latest = State(Data(sample)) }
    #endif
    return
    #else
    queue.async { [self] in
      users += 1
      if central == nil { central = CBCentralManager(delegate: self, queue: queue) }
    }
    #endif
  }
  func stop() {
    #if !targetEnvironment(simulator)
    queue.async { [self] in
      users -= 1
      guard users == 0, let central else { return }
      rumble(0, 0, 1)
      settings(lizard: true)
      // Hand the keyboard and mouse back before letting go of the connection.
      queue.asyncAfter(deadline: .now() + 0.15) { [self] in
        guard users == 0, central === self.central else { return }
        if let device, central.state == .poweredOn { central.cancelPeripheralConnection(device) }
        if central.state == .poweredOn { central.stopScan() }
        self.central = nil
        lost()
      }
    }
    #endif
  }
  /// While a menu is open the controller drives the system's focus again.
  func rest(_ on: Bool) {
    queue.async { [self] in
      guard resting != on else { return }
      resting = on
      settings(lizard: on)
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
    guard let kind = report.first, (0x80...0x85).contains(kind) else { return }
    queue.async { [self] in write(report.dropFirst(), Self.id(kind + 0x35), acknowledged: false) }
  }

  private func rumble(_ low: UInt8, _ high: UInt8, _ ms: Int) {
    shake?.cancel()
    shake = nil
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
  // Settings: 9 is the built-in keyboard and mouse, 48 the motion sensors.
  private func settings(lizard: Bool) {
    var b = [UInt8](repeating: 0, count: 63)
    b.replaceSubrange(0..<8, with: [0x87, 6, 9, lizard ? 1 : 0, 0, 48, lizard ? 0 : 0x18, 0])
    write(Data(b), Self.command, acknowledged: true)
  }
  private func write(_ data: Data, _ id: CBUUID, acknowledged: Bool) {
    guard let device, let part = parts[id], device.state == .connected else { return }
    let ack = acknowledged ? part.properties.contains(.write) : !part.properties.contains(.writeWithoutResponse)
    // A full buffer would drop it silently, and the next repeat is 40 ms away.
    if !ack && !device.canSendWriteWithoutResponse { return }
    device.writeValue(data, for: part, type: ack ? .withResponse : .withoutResponse)
  }
  private func lost() {
    keep?.cancel()
    keep = nil
    shake?.cancel()
    shake = nil
    parts = [:]
    device = nil
    lock.withLock { latest = nil }
  }
  // A paired controller that wakes connects to the system without advertising,
  // so look at the connected devices every two seconds as well as scanning.
  private func find() {
    guard let central, central.state == .poweredOn, device == nil else { return }
    let known = central.retrieveConnectedPeripherals(withServices: [CBUUID(string: "180A")])
    if let match = known.first(where: { $0.name?.hasPrefix("Steam") == true }) { return connect(match) }
    if !central.isScanning { central.scanForPeripherals(withServices: [Self.service]) }
    queue.asyncAfter(deadline: .now() + 2) { [weak self] in
      if self?.central === central { self?.find() }
    }
  }
  private func connect(_ found: CBPeripheral) {
    device = found
    found.delegate = self
    central?.stopScan()
    central?.connect(found)
  }
}

extension SteamPad: CBCentralManagerDelegate, CBPeripheralDelegate {
  func centralManagerDidUpdateState(_ central: CBCentralManager) {
    guard central === self.central else { return }
    if central.state == .poweredOn { find() } else { lost() }
  }
  func centralManager(_ central: CBCentralManager, didDiscover found: CBPeripheral,
    advertisementData: [String: Any], rssi: NSNumber) {
    if central === self.central && device == nil { connect(found) }
  }
  func centralManager(_ central: CBCentralManager, didConnect found: CBPeripheral) {
    if found === device { found.discoverServices([Self.service]) }
  }
  func centralManager(_ central: CBCentralManager, didFailToConnect found: CBPeripheral, error: Error?) {
    guard central === self.central, found === device else { return }
    lost()
    // Not at once: a controller that refuses would keep the radio busy.
    queue.asyncAfter(deadline: .now() + 2) { [weak self] in self?.find() }
  }
  func centralManager(_ central: CBCentralManager, didDisconnectPeripheral found: CBPeripheral, error: Error?) {
    guard central === self.central, found === device else { return }
    lost()
    find()
  }
  func peripheral(_ found: CBPeripheral, didDiscoverServices error: Error?) {
    for service in found.services ?? [] { found.discoverCharacteristics(nil, for: service) }
  }
  func peripheral(_ found: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
    guard found === device else { return }
    for part in service.characteristics ?? [] { parts[part.uuid] = part }
    guard keep == nil, let input = parts[Self.input] else { return }
    found.setNotifyValue(true, for: input)
    // The controller goes back to keyboard and mouse a few seconds after the last command.
    let timer = DispatchSource.makeTimerSource(queue: queue)
    timer.schedule(deadline: .now(), repeating: 3)
    timer.setEventHandler { [weak self] in
      if let self, !resting { settings(lizard: false) }
    }
    timer.resume()
    keep = timer
  }
  func peripheral(_ found: CBPeripheral, didUpdateValueFor part: CBCharacteristic, error: Error?) {
    guard found === device, part.uuid == Self.input, let data = part.value, let state = State(data) else { return }
    lock.withLock {
      latest = state
      received += 1
    }
  }
}
