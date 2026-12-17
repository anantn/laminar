// swiftc -import-objc-header core/live/include/Live.h clients/apple/SteamPad.swift clients/apple/DualSense.swift clients/apple/SteamPadTests.swift
import Foundation

@main struct SteamPadTests {
  static func main() {
    // Sequence, A + Steam + L4, both triggers, sticks, pads with pressure, clock, motion.
    var b: [UInt8] = [7, 0x01, 0x00, 0x03, 0x00]
    for v: Int16 in [32767, 16384, -32768, 32767, 0, -100, 1000, -1000, 500, 2000, -2000, 600] {
      b += withUnsafeBytes(of: v.littleEndian, Array.init)
    }
    b += [1, 2, 3, 4]
    for v: Int16 in [1, 2, 3, 4, 5, 6] { b += withUnsafeBytes(of: v.littleEndian, Array.init) }
    precondition(b.count == 45)
    let s = SteamPad.State(Data(b))!
    precondition(SteamPad.State.names.filter { s.buttons & $0.bit != 0 }.map(\.name) == ["A", "Steam", "L4"])
    precondition(s.leftPad == [1000, -1000] && s.pressure == [500, 600] && s.rightPad == [2000, -2000])
    precondition(s.accel == [1, 2, 3] && s.gyro == [4, 5, 6])
    let p = s.pad
    precondition(p.buttons == 1 | 1 << 14 | 1 << 16 && p.caps == 7 && p.kind == 3)
    precondition(p.lx == -32768 && p.ly == 32767 && p.ry == -100 && p.lt == 255 && p.rt == 128)
    precondition(p.touch.0 == (33768, 33767, 1000) && p.touch.1 == (34768, 34767, 1200))
    precondition(p.accel == (0, 1, -1) && p.gyro == (4, 6, -5))
    // Each named button has a bit of its own, and a slice keeps its own indices.
    precondition(Set(SteamPad.State.names.map(\.bit)).count == SteamPad.State.names.count)
    precondition(SteamPad.State(Data([0] + b).dropFirst()) == s)
    precondition(SteamPad.State(Data(b.dropLast())) == nil)
    // What games write to a DualSense's triggers: ten zones, or a start.
    let zones: [UInt8] = [0x21, 0b1000, 0b10, 0, 0x0E, 0, 0x08, 0, 0, 0, 0]
    precondition(TriggerEffect(zones) == .feedback([0, 0, 0, 1, 0, 0, 0, 0, 0, 0.25]))
    precondition(TriggerEffect([0x25, 0b100, 0b1, 7, 0, 0, 0, 0, 0, 0, 0]) == .weapon(2 / 9.0, 8 / 9.0, 1))
    precondition(TriggerEffect([0x05] + [UInt8](repeating: 0, count: 10)) == .off)
    precondition(TriggerEffect([0x26, 1, 0, 3, 0, 0, 0, 0, 0, 40, 0]) == .vibration([0.5] + [Float](repeating: 0, count: 9), 40))
    print("Passed Steam Controller report")
  }
}
