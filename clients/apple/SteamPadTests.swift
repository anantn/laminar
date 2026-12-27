// swiftc -import-objc-header core/live/include/Live.h clients/apple/SteamPad.swift clients/apple/DualSense.swift clients/apple/SteamPadTests.swift
import CoreBluetooth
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
    let s = SteamPad.State(Data(b), report: .v45)!
    precondition(SteamPad.State.names.filter { s.buttons & $0.bit != 0 }.map(\.name) == ["A", "Steam", "L4"])
    precondition(s.leftPad == [1000, -1000] && s.pressure == [500, 600] && s.rightPad == [2000, -2000])
    precondition(s.accel == [1, 2, 3] && s.gyro == [4, 5, 6])
    let p = s.pad
    precondition(p.buttons == 1 | 1 << 14 | 1 << 16 && p.caps == 7 && p.kind == 3)
    precondition(p.lx == -32768 && p.ly == 32767 && p.ry == -100 && p.lt == 255 && p.rt == 128)
    precondition(p.touch.0 == (33768, 33767, 1000) && p.touch.1 == (34768, 34767, 1200))
    precondition(p.accel == (0, 1, -1) && p.gyro == (4, 6, -5))
    var pads = s
    pads.buttons = 0x4000000 | 0x200000
    pads.pressure = [3001, 32768]
    precondition(pads.pad.buttons == 1 << 20 | 1 << 23)
    precondition(pads.pad.touch.0.2 == 6002 && pads.pad.touch.1.2 == 65535)
    pads.buttons = 0x400000 | 0x2000000
    precondition(pads.pad.buttons == 1 << 21 | 1 << 22)
    // Each named button has a bit of its own, and a slice keeps its own indices.
    precondition(Set(SteamPad.State.names.map(\.bit)).count == SteamPad.State.names.count)
    precondition(SteamPad.State(Data([0] + b).dropFirst(), report: .v45) == s)
    var newer = b
    newer.removeSubrange(29..<31)
    newer.insert(contentsOf: [1, 2], at: 17)
    precondition(SteamPad.State(Data(newer), report: .v47) == s)
    for (bytes, report) in [(b, SteamPad.Report.v45), (newer, .v47)] {
      precondition(SteamPad.State(Data(bytes.dropLast()), report: report) == nil)
      precondition(SteamPad.State(Data(bytes + [0]), report: report) == nil)
    }
    let a = CBUUID(string: "100F6C7A-1735-4313-B402-38567131E5F3")
    let c = CBUUID(string: "100F6C7C-1735-4313-B402-38567131E5F3")
    precondition(SteamPad.Report.preferred(in: [a]) == .v45)
    precondition(SteamPad.Report.preferred(in: [a, c]) == .v47)
    precondition(SteamPad.Report.preferred(in: [c, a]) == .v47)
    precondition(SteamPad.Report.preferred(in: [CBUUID(string: "180A")]) == nil)
    let original = CBUUID(string: "100F6C33-1735-4313-B402-38567131E5F3")
    precondition(SteamPad.Report.preferred(in: [original]) == .classic)
    precondition(SteamPad.Report.preferred(in: [original, a]) == .v45)
    classic()
    feedback()
    // What games write to a DualSense's triggers: ten zones, or a start.
    let zones: [UInt8] = [0x21, 0b1000, 0b10, 0, 0x0E, 0, 0x08, 0, 0, 0, 0]
    precondition(TriggerEffect(zones) == .feedback([0, 0, 0, 1, 0, 0, 0, 0, 0, 0.25]))
    precondition(TriggerEffect([0x25, 0b100, 0b1, 7, 0, 0, 0, 0, 0, 0, 0]) == .weapon(2 / 9.0, 8 / 9.0, 1))
    precondition(TriggerEffect([0x05] + [UInt8](repeating: 0, count: 10)) == .off)
    precondition(TriggerEffect([0x26, 1, 0, 3, 0, 0, 0, 0, 0, 40, 0]) == .vibration([0.5] + [Float](repeating: 0, count: 9), 40))
    print("Passed Steam Controller report")
  }

  static func feedback() {
    var f = SteamPad.Feedback()
    var s = SteamPad.State()
    var down = Action()
    down.kind = 6
    var left = down
    left.key = 1
    s.buttons = 0x200000 | 0x4000000
    s.pressure.y = 3001
    precondition(f.reports([down, left], s) == [Data([0x82, 2, 2, 0]), Data([0x82, 1, 2, 0])])
    var up = down, release = left
    up.kind = 7
    release.kind = 7
    precondition(f.reports([up, release], SteamPad.State()) == [Data([0x82, 2, 2, 250]), Data([0x82, 1, 2, 250])])
    s.triggers = [32767, 32767]
    precondition(f.reports([down, left], s).isEmpty)
    precondition(f.reports([up, release], SteamPad.State()).isEmpty)

    var scroll = Action()
    scroll.kind = 3
    scroll.phase = 2
    scroll.y = -39
    s = SteamPad.State()
    s.buttons = 0x2000000
    precondition(f.reports([scroll], s).isEmpty)
    s.buttons = 0
    scroll.y = -1
    let tick = Data([0x82, 1, 1, 250])
    precondition(f.reports([scroll], s) == [tick])
    scroll.y = 0
    scroll.x = 119
    precondition(f.reports([scroll], s) == [tick])
    scroll.x = 1
    precondition(f.reports([scroll], s) == [tick])
    var end = Action()
    end.kind = 3
    end.phase = 4
    scroll.x = 40
    precondition(f.reports([end, scroll], s).isEmpty)
    s.buttons = 0x2000000
    s.left.x = 12000
    precondition(f.reports([scroll], s).isEmpty)
    s = SteamPad.State(classic: true)
    s.buttons = 0x400000 | 0x4000000 | 0x2000000
    precondition(f.reports([scroll], s, pending: 1).isEmpty)
    precondition(f.reports([down, left, up, release, scroll], s) == [
      Data([0xC0, 0x8F, 8, 1, 0x90, 1, 0, 0, 1] + Array(repeating: 0, count: 10))
    ])
  }

  static func classic() {
    func packet(_ bytes: [UInt8]) -> Data {
      Data(bytes + Array(repeating: 0, count: 19 - bytes.count))
    }
    precondition(SteamPad.Classic.commands(lizard: false) == [
      packet([0xC0, 0x81]), packet([0xC0, 0x8E, 0]),
      packet([0xC0, 0x87, 12, 49, 2, 0, 7, 7, 0, 8, 7, 0, 24, 0, 0]),
    ])
    precondition(SteamPad.Classic.commands(lizard: true) == [
      packet([0xC0, 0x85]), packet([0xC0, 0x8E, 0]), packet([0xC0, 0x87, 3, 8, 0, 0]),
    ])
    var reader = SteamPad.Classic()
    let first = packet([0x80, 0xF4, 3, 0x80, 0, 0x1E, 129, 255, 7, 8, 9,
                        0, 0x80, 0xFF, 0x7F, 0x10, 0x27, 0, 0])
    let second = packet([0xC1, 0x10, 0x27, 0, 0])
    precondition(reader.read(first) == nil)
    let s = reader.read(Data([3]) + second)!
    precondition(s.classic && s.left == [-32768, 32767] && s.right == .zero)
    precondition(s.triggers == [20810, 32767] && s.pressure == .zero)
    precondition(s.leftPad == [9659, -2588] && s.rightPad == [9659, 2588])
    precondition(s.pad.kind == 3 && s.pad.caps == 3 && s.pad.buttons == 0xF00001)
    game(s.pad)

    let buttons = packet([0xC0, 0x14, 0, 0x20, 0, 0x18])
    var changed = s
    changed.buttons = 0x2 | 0x2000000 | 0x200000
    precondition(reader.read(buttons) == changed)
    precondition(reader.read(first) == nil)
    precondition(reader.read(packet([0xC2])) == nil && reader.read(second) == nil)
    precondition(reader.read(first) == nil && reader.read(buttons) == changed)
    precondition(reader.read(second) == nil)
    precondition(reader.read(buttons.dropFirst()) == nil && reader.read(Data([2]) + buttons) == nil)
    precondition(reader.read(packet([0x40, 0x14])) == nil && reader.read(packet([0xC0, 0x15])) == nil)
    precondition(reader.read(packet([0xC0, 0xF4, 3])) == nil)
    precondition(reader.read(packet([0xC0, 0x14, 0x1C])) == nil)
    precondition(reader.read(packet([0xC0, 4])) == changed)

    let names = ["R2 click", "L2 click", "R1", "L1", "Y", "B", "X", "A", "", "", "", "",
                 "View", "Steam", "Menu", "L4", "R4", "Left pad click", "Right pad click",
                 "Left pad touch", "Right pad touch", "", "L3", ""]
    for (bit, name) in names.enumerated() {
      var b = packet([0xC0, 0x14, 0])
      b[3 + bit / 8] = 1 << (bit % 8)
      let state = reader.read(b)!
      precondition(state.buttons == (SteamPad.State.names.first { $0.name == name }?.bit ?? 0))
      precondition(state.leftPad == (bit == 19 ? s.leftPad : .zero))
      precondition(state.rightPad == (bit == 20 ? s.rightPad : .zero))
    }
    let edges = reader.read(packet([0xC0, 0x14, 3, 0, 0, 0x18, 255, 127, 255, 127, 0, 128, 0, 128]))!
    precondition(edges.leftPad.x == 32767 && edges.rightPad.y == -32768)
  }

  static func game(_ sample: Pad) {
    var p = sample
    p.index = 2
    let g = SteamPad.game(p)
    precondition(g.kind == 1 && g.caps == 3 && g.index == 2 && g.buttons == 1 | 1 << 7 | 1 << 11)
    precondition(g.rx == 9659 && g.ry == 2588 && g.lx == p.lx && g.ly == p.ly && g.lt == p.lt && g.rt == p.rt)
    precondition(g.touch.0 == (0, 0, 0) && g.touch.1 == (0, 0, 0))
    p.buttons = 1 << 20 | 1 << 22
    for (x, y, bits): (Int, Int, UInt32) in [
      (0, 0, 0), (4000, 4000, 0), (0, 7000, 1), (0, -7000, 2), (-7000, 0, 4), (7000, 0, 8),
      (-5000, 5000, 5), (5000, 5000, 9), (-5000, -5000, 6), (5000, -5000, 10),
    ] {
      p.touch.0 = (UInt16(32768 + x), UInt16(32767 - y), 0)
      precondition(SteamPad.game(p).buttons == bits << 8)
    }
    for flags: UInt32 in [1 << 20, 1 << 22, 1 << 21] {
      p.buttons = flags
      precondition(SteamPad.game(p).buttons == (flags == 1 << 21 ? 1 << 7 : 0))
    }
    p.buttons = 1
    p.touch = ((0, 0, 0), (0, 0, 0))
    let blank = SteamPad.game(p)
    precondition(blank.buttons == 1 && blank.rx == 0 && blank.ry == 0)
    for caps: UInt8 in [3, 0] {
      var rest = Pad()
      (rest.kind, rest.caps) = (3, caps)
      let paused = SteamPad.game(rest)
      precondition(paused.kind == 1 && paused.caps == caps && paused.buttons == 0 && paused.rx == 0 && paused.ry == 0)
    }
  }
}
