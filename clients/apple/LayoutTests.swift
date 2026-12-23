// swiftc -parse-as-library clients/apple/Layout.swift clients/apple/LayoutTests.swift -o target/ci/layout
// Where the picture and the bar lie on the Duo: the
// picture at the top and the bar in the black below it, over the picture's
// bottom right only when no black is left.
import SwiftUI

@main struct LayoutTests {
  /// The bar's strip on a phone: BarShape.phone's thickness and 8 pt above and below.
  static let strip: CGFloat = 47 + 16
  static var failed = 0
  static func check(_ ok: Bool, _ what: String) {
    if !ok { failed += 1; print("FAIL \(what)") }
  }
  /// The screen without the edges, as Client.swift lays it out.
  static func screen(_ size: CGSize, bottom: CGFloat) -> CGRect {
    let s = Fit.shown(CGRect(x: 0, y: 0, width: size.width, height: size.height - bottom), in: size)
    let floor = Fit.floor(panel: CGRect(origin: .zero, size: size), window: size, home: bottom)
    return CGRect(x: s.minX, y: s.minY, width: s.width, height: floor - s.minY)
  }
  /// What a computer that follows the viewer makes of a rectangle asked for:
  /// 2x, no wider than 16:9 (core's rule for touch viewers), whole steps of 8.
  static func made(_ r: CGRect) -> CGSize {
    let h = max(r.height, r.width / (16 / 9))
    return CGSize(width: (r.width * 2 / 8).rounded(.down) * 8, height: (h * 2 / 8).rounded(.up) * 8)
  }
  static func main() {
    // Folded sideways once had the bar over the picture.
    let screens: [(String, CGSize, CGFloat)] = [
      ("folded upright", CGSize(width: 466, height: 678), 21),
      ("folded sideways", CGSize(width: 678, height: 466), 35),
      ("folded sideways, no home bar", CGSize(width: 678, height: 466), 0),
      ("open upright", CGSize(width: 871, height: 1268), 21),
      ("open sideways", CGSize(width: 1268, height: 871), 21),
    ]
    for (name, size, bottom) in screens {
      let screen = screen(size, bottom: bottom)
      let asked = Fit.asked(screen, floor: screen.maxY, strip: strip)
      check(abs(screen.maxY - asked.maxY - strip) < 0.5 && asked.minY == screen.minY && asked.width == screen.width,
            "\(name): asks for the room above the strip, as before the menu")
    }
    // A screen too short to give up a strip keeps all of it.
    let short = CGRect(x: 0, y: 0, width: 600, height: 100)
    check(Fit.asked(short, floor: short.maxY, strip: strip) == short, "a short screen asks for all of itself")
    if failed > 0 { print("\(failed) layout checks failed"); exit(1) }
    print("layout: all checks passed")
  }
}
