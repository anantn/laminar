import GameController

// A game writes a DualSense's trigger effects as a mode and ten bytes. Apple
// takes them as named effects. The layouts are those of Nielk1's
// TriggerEffectGenerator (MIT): 0x21, 0x25 and 0x26 are the official ones, 1, 2
// and 6 the simple ones that older games use.
enum TriggerEffect: Equatable {
  case off
  case feedback([Float])  // one strength for each of ten zones
  case push(Float, Float)  // start, strength
  case weapon(Float, Float, Float)  // start, end, strength
  case vibration([Float], Float)  // strengths, hertz
  case buzz(Float, Float, Float)  // start, strength, hertz

  init?(_ b: [UInt8]) {
    guard b.count == 11 else { return nil }
    func part(_ i: Int) -> Float { Float(b[i]) / 255 }
    let zones = Int(b[1]) | Int(b[2]) << 8
    let packed = (0..<4).reduce(UInt32(0)) { $0 | UInt32(b[3 + $1]) << (8 * $1) }
    let strengths = (0..<10).map { zones >> $0 & 1 == 0 ? 0 : Float(packed >> (3 * $0) & 7 + 1) / 8 }
    switch b[0] {
    case 0, 5: self = .off
    case 0x21: self = .feedback(strengths)
    case 0x25:
      guard zones.nonzeroBitCount == 2 else { return nil }
      self = .weapon(Float(zones.trailingZeroBitCount) / 9, Float(zones.bitWidth - 1 - zones.leadingZeroBitCount) / 9,
        Float(min(b[3], 7) + 1) / 8)
    case 0x26: self = .vibration(strengths, Float(b[9]))
    case 1: self = .push(part(1), part(2))
    case 2: self = .weapon(part(1), max(part(1), part(2)), part(3))
    case 6: self = .buzz(part(3), part(2), Float(b[1]))
    default: return nil
    }
  }
  func apply(to trigger: GCDualSenseAdaptiveTrigger) {
    func ten(_ v: [Float]) -> (Float, Float, Float, Float, Float, Float, Float, Float, Float, Float) {
      (v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9])
    }
    switch self {
    case .off: trigger.setModeOff()
    case .feedback(let v): trigger.setModeFeedback(resistiveStrengths: .init(values: ten(v)))
    case .push(let start, let strength): trigger.setModeFeedbackWithStartPosition(start, resistiveStrength: strength)
    case .weapon(let start, let end, let strength):
      trigger.setModeWeaponWithStartPosition(start, endPosition: end, resistiveStrength: strength)
    // Apple counts to 1 where the controller counts to 255 hertz.
    case .vibration(let v, let hertz): trigger.setModeVibration(amplitudes: .init(values: ten(v)), frequency: hertz / 255)
    case .buzz(let start, let strength, let hertz):
      trigger.setModeVibrationWithStartPosition(start, amplitude: strength, frequency: hertz / 255)
    }
  }
}

extension Pad {
  /// What only some controllers have, beyond an ordinary gamepad.
  mutating func add(_ c: GCController) {
    func press(_ bit: Int, _ button: GCControllerButtonInput?) {
      if button?.isPressed == true { buttons |= 1 << bit }
    }
    // The system reports a lifted finger as the exact middle.
    func finger(_ pad: GCControllerDirectionPad, _ bit: Int) -> (UInt16, UInt16, UInt16) {
      let x = pad.xAxis.value, y = pad.yAxis.value
      guard x != 0 || y != 0 else { return (0, 0, 0) }
      buttons |= 1 << bit
      return (UInt16((x + 1) * 32767.5), UInt16((1 - y) * 32767.5), 32768)
    }
    if let g = c.extendedGamepad as? GCDualSenseGamepad {
      kind = 2
      press(20, g.touchpadButton)
      touch = (finger(g.touchpadPrimary, 22), finger(g.touchpadSecondary, 23))
    } else if let g = c.extendedGamepad as? GCDualShockGamepad {
      kind = 4
      press(20, g.touchpadButton)
      touch = (finger(g.touchpadPrimary, 22), finger(g.touchpadSecondary, 23))
    } else if let g = c.extendedGamepad as? GCXboxGamepad {
      kind = 1
      for (bit, button) in [
        (15, g.buttonShare), (16, g.paddleButton3), (17, g.paddleButton4), (18, g.paddleButton1), (19, g.paddleButton2),
      ] { press(bit, button) }
    }
    guard let m = c.motion, m.sensorsActive else { return }
    // Turned as SDL does: Apple's axes for turning and for gravity differ.
    func units(_ v: Double, _ full: Double) -> Int16 { Int16(clamping: Int(v / full * 32768)) }
    if m.hasRotationRate {
      let r = m.rotationRate, full = 2000 * Double.pi / 180
      gyro = (units(r.x, full), units(r.z, full), units(-r.y, full))
    }
    if m.hasGravityAndUserAcceleration {
      let a = m.acceleration
      accel = (units(-a.x, 4), units(-a.y, 4), units(-a.z, 4))
    }
  }
}
