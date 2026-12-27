// swiftc -import-objc-header core/live/include/Live.h clients/apple/{SteamPad,DualSense,SteamMenu,SteamMenuTests}.swift -o target/ci/steam-menu
import Foundation

@main struct SteamMenuTests {
  static func main() {
    let here = CGRect(x: 100, y: 100, width: 80, height: 60)
    let frames = [here, here.offsetBy(dx: -90, dy: 10), here.offsetBy(dx: 85, dy: 65),
                  here.offsetBy(dx: 200, dy: 0), here.offsetBy(dx: 120, dy: 0),
                  here.offsetBy(dx: 0, dy: 1400)]
    precondition(SteamMove.left.next(from: here, among: frames) == 1)
    precondition(SteamMove.right.next(from: here, among: frames) == 4)
    precondition(SteamMove.down.next(from: here, among: frames) == 5)
    precondition(SteamMove.up.next(from: here, among: frames) == nil)
    precondition(SteamMove.up.next(from: frames[5], among: [frames[2]]) == 0)

    var menu = SteamMenu(), state = SteamPad.State()
    var moves: [SteamMove] = []
    func read(_ time: Double) { menu.sample(state, at: time) { moves.append($0) } }
    state.right = [12000, 0]
    read(0)
    precondition(moves.isEmpty && state.point!.0 > 0.3)
    state.right = [12000, 20000]
    read(0); read(0.39); read(0.4); read(0.51); read(0.52)
    precondition(moves == [.up, .up, .up] && state.point!.1 < 0)
    state.right = [12000, 0]
    read(0.53)
    state.right = [24000, 0]
    read(0.54)
    state.right = .zero
    read(0.55)
    state.left = [-32768, 0]
    read(0.56)
    precondition(moves == [.up, .up, .up, .left])

    moves = []
    state.classic = true
    read(1)
    precondition(moves.isEmpty && state.point!.0 < 0)
    state.left = .zero
    state.leftPad = [-30000, 0]
    state.rightPad = [0, 20000]
    precondition(state.point == nil)
    state.buttons = 0x2000000 | 0x200000
    read(2)
    precondition(moves.isEmpty && state.point!.0 < 0)
    state.leftPad = [-16001, 500]
    read(2.1)
    precondition(moves.isEmpty)
    state.leftPad = [0, 8000]
    state.rightPad = [0, 6000]
    read(2.2)
    state.leftPad = [12000, 8000]
    read(2.3)
    state.buttons = 0
    read(2.4)
    state.buttons = 0x200000
    state.rightPad = [0, -32768]
    read(2.5)
    precondition(moves == [.right, .right, .down, .right] && state.point!.1 > 0)
    ring()
    print("Passed Steam Controller menus")
  }

  static func ring() {
    var ring = SteamRing(), s = SteamPad.State()
    // Opened with View and Menu while a finger scrolled.
    s.buttons = 0x4040 | 0x2000000
    s.leftPad = [30000, 0]
    precondition(ring.sample(s, at: 0) == nil)
    s.buttons = 0x4000 | 0x2000000
    precondition(ring.sample(s, at: 0.01) == nil)
    s.buttons = 0
    precondition(ring.sample(s, at: 0.02) == nil)
    s.right = [32767, 0]
    precondition(ring.sample(s, at: 0.03) == .point(1, 0))
    s.right = .zero
    precondition(ring.sample(s, at: 0.04) == nil)
    s.buttons = 1
    precondition(ring.sample(s, at: 0.05) == nil)
    s.buttons = 0
    precondition(ring.sample(s, at: 0.06) == .choose)
    // A firm press on the pad that points.
    s.buttons = 0x200000
    s.rightPad = [0, 32767]
    precondition(ring.sample(s, at: 1) == .point(0, -1))
    s.pressure.y = 3001
    precondition(ring.sample(s, at: 1.1) == .point(0, -1))
    s.pressure.y = 1999
    precondition(ring.sample(s, at: 1.2) == .choose)
    s.buttons = 0x2000
    s.pressure = .zero
    precondition(ring.sample(s, at: 2) == .move(.up) && ring.sample(s, at: 2.3) == nil)
    precondition(ring.sample(s, at: 2.4) == .move(.up) && ring.sample(s, at: 2.53) == .move(.up))
    s.buttons = 0x4040
    precondition(ring.sample(s, at: 3) == nil)
    s.buttons = 0x40
    precondition(ring.sample(s, at: 3.1) == nil)
    s.buttons = 0
    precondition(ring.sample(s, at: 3.2) == .close)
  }
}
