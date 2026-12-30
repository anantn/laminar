// swiftc -parse-as-library clients/apple/Layout.swift clients/apple/LayoutTests.swift -o target/ci/layout
import SwiftUI

@main struct LayoutTests {
  static let strip: CGFloat = 63
  static var failed = 0
  static func check(_ ok: Bool, _ what: String) {
    if !ok { failed += 1; print("FAIL \(what)") }
  }
  /// Each square corner must lie inside the quarter circle at that end of the glass.
  static func corners(_ rect: CGRect, in size: CGSize, radius: CGFloat, _ name: String) {
    for x in [rect.minX, size.width - rect.maxX] {
      for y in [rect.minY, size.height - rect.maxY] {
        check(x >= 0 && y >= 0 && hypot(max(0, radius - x), max(0, radius - y)) <= radius,
              "\(name): corner \(x), \(y) clears the glass")
      }
    }
  }

  static func landscape(_ name: String, _ w: CGFloat, _ h: CGFloat, old: CGSize, width: Int) {
    let size = CGSize(width: w, height: h), panel = CGRect(origin: .zero, size: size)
    // With the side insets discarded, as in the old layout.
    let before = Fit(size, EdgeInsets(top: 0, leading: 0, bottom: 20, trailing: 0), phone: true, panel: panel)
    check(before.asked.size == old, "\(name): old request")
    let expected = panel.insetBy(dx: 62, dy: 0)
    for (left, right): (CGFloat, CGFloat) in [(62, 62), (62, 0), (0, 62)] {
      let edges = EdgeInsets(top: 0, leading: left, bottom: 20, trailing: right)
      let fit = Fit(size, edges, phone: true, panel: panel)
      check(fit.strips(fitted: expected, keyboard: false, live: true) == nil, "no sideways strips")
      check(fit.asked == expected && fit.screen == expected && fit.bare == expected, "\(name): same fit either way")
      corners(fit.screen, in: size, radius: 62, name)
      let typing = Fit(size, edges, phone: true, panel: panel, covered: 180)
      check(typing.asked == expected && typing.bare == expected && typing.screen == CGRect(
        x: 62, y: 0, width: w - 124, height: h - 180), "\(name): keyboard covers only the foot")
      check(fit.desktopWidth(1360, height: 768) == width, "\(name): keep the phone's shape")
      let native = Fit.rect(in: fit.screen, stream: CGSize(width: width, height: 768))
      check(native.height == h && abs(native.width - expected.width) < 4, "\(name): full height within a desktop step")
      for stream in [CGSize(width: 1920, height: 1080), old] {
        let r = Fit.rect(in: fit.screen, stream: stream)
        check(r.midX == w / 2 && r.midY == h / 2 && (r.height == h || r.width == expected.width)
              && abs(r.width / r.height - stream.width / stream.height) < 0.001, "\(name): fixed stream fits")
        corners(r, in: size, radius: 62, name)
      }
    }
  }

  static func strips() {
    let size = CGSize(width: 402, height: 874)
    let fit = Fit(size, EdgeInsets(top: 62, leading: 0, bottom: 34, trailing: 0),
                  phone: true, panel: CGRect(origin: .zero, size: size))
    let r = fit.bare
    check(fit.strips(fitted: r, keyboard: false, live: true) == Strips(top: 62, bottom: 44), "both strips")
    let glass = CGRect(origin: .zero, size: size)
    let edges = Strips(top: 62, bottom: 44)
    check(edges.picture(in: glass) == r, "touches stay between the strips")
    // At 3x, the old picture occupies rows 186..<2490. Sliding it up
    // reveals one more real row at a time until it reaches the glass.
    func viewport(_ centre: Float, _ zoom: Float, _ expected: Range<Int>) {
      let view = SIMD4<Float>(0.4, centre, zoom, zoom)
      let (rows, drawn) = edges.viewport(height: 2622, points: size.height, view: view)
      check(rows == expected, "real picture \(rows), expected \(expected)")
      check(drawn.x == view.x && drawn.z == view.z, "horizontal pan and zoom")
      for row in [rows.lowerBound, 186, 1000, rows.upperBound - 1] {
        let old = ((Float(row - 186) + 0.5) / 2304 - 0.5) / zoom + centre
        let new = ((Float(row - rows.lowerBound) + 0.5) / Float(rows.count) - 0.5) / drawn.w + drawn.y
        check(abs(old - new) < 0.000001, "same desktop pixel at row \(row)")
      }
    }
    for up in 0...187 {
      viewport(0.5 + Float(up) / 2304, 1, max(0, 186 - up)..<(2490 - up))
    }
    viewport(0.875, 1, 0..<1626) // keyboard, scrolled to the dock
    viewport(0.5, 1.0625, 114..<2562) // part of each strip
    viewport(0.25, 2, 186..<2622)
    viewport(0.5, 2, 0..<2622)
    viewport(0.75, 2, 0..<2490)
    let native = Fit.rect(in: r, stream: CGSize(width: 1536, height: 2928))
    check(fit.strips(fitted: native, keyboard: false, live: true) ==
          Strips(top: native.minY, bottom: size.height - native.maxY), "no seam at rounded desktop size")
    check(fit.strips(fitted: native, keyboard: true, live: true) == Strips(top: 62, bottom: 0), "keyboard")
    for top in [native.minY, r.minY] {
      let extra = Strips(top: top, bottom: size.height - top - native.height)
      let drawn = extra.viewport(height: 2622, points: size.height, view: SIMD4(0.5, 0.5, 1, 1))
      check(drawn.rows.count == Int((native.height * 3).rounded()), "same scale while the keyboard moves")
    }
    check(fit.strips(fitted: r, keyboard: false, live: false) == nil, "not live")
    for picture in [CGRect.zero, Fit.rect(in: r, stream: CGSize(width: 1920, height: 1080)),
                    r.insetBy(dx: 0, dy: 4), r.insetBy(dx: 10, dy: 0)] {
      for keyboard in [true, false] {
        check(fit.strips(fitted: picture, keyboard: keyboard, live: true) == nil, "empty or letterboxed")
      }
    }
  }

  static func main() {
    strips()
    landscape("18 Pro", 874, 402, old: CGSize(width: 840, height: 318), width: 1432)
    landscape("18 Pro Max", 956, 440, old: CGSize(width: 922, height: 356), width: 1448)
    // Before and after, in points. A half-open Duo's panel ends at the hinge.
    func unchanged(_ name: String, _ w: CGFloat, _ h: CGFloat, _ bottom: CGFloat,
                   _ width: CGFloat, _ height: CGFloat, phone: Bool = true, half: Bool = false) {
      let size = CGSize(width: w, height: h)
      let panel = CGRect(x: 0, y: 0, width: half && w > h ? w / 2 : w, height: half && h > w ? h / 2 : h)
      let side: CGFloat = phone && bottom > 0 && w > h ? 71 : 0
      let edges = EdgeInsets(top: h > w ? 62 : 0, leading: side, bottom: bottom, trailing: side)
      let fit = Fit(size, edges, phone: phone, panel: panel)
      check(fit.strips(fitted: fit.screen, keyboard: false, live: true) == nil, "\(name): no strips")
      check(fit.asked == CGRect(x: 17, y: 17, width: width, height: height)
            && fit.screen == CGRect(x: 17, y: 17, width: width, height: height + strip), "\(name): unchanged")
      // Test the old margin against a 55 pt radius, even on less rounded screens.
      corners(Fit.rect(in: fit.screen, stream: fit.asked.size), in: size, radius: 55, name)
    }
    unchanged("SE upright", 375, 667, 0, 341, 570)
    unchanged("SE sideways", 667, 375, 0, 633, 278)
    unchanged("Duo closed", 466, 678, 21, 432, 594)
    unchanged("Duo closed sideways", 678, 466, 35, 644, 382)
    unchanged("Duo without home bar", 678, 466, 0, 644, 369)
    unchanged("Duo open", 871, 1268, 21, 837, 1184)
    unchanged("Duo open sideways", 1268, 871, 21, 1234, 787)
    unchanged("Duo laptop", 871, 1268, 21, 837, 554, half: true)
    unchanged("Duo book", 1268, 871, 21, 617, 787, half: true)
    unchanged("iPad", 1032, 1376, 21, 998, 1292, phone: false)
    unchanged("iPad sideways", 1376, 1032, 21, 1342, 948, phone: false)
    // A screen too short to give up a strip keeps all of it.
    let short = CGRect(x: 0, y: 0, width: 600, height: 100)
    check(Fit.asked(short, floor: short.maxY, strip: strip) == short, "a short screen asks for all of itself")
    // An upright iPhone's picture goes from side to side, and the glass cuts none of its corners.
    let phones: [(String, CGSize, EdgeInsets, CGFloat)] = [
      ("iPhone 18 Pro", CGSize(width: 402, height: 874), EdgeInsets(top: 62, leading: 0, bottom: 34, trailing: 0), 62),
      ("iPhone 18 Pro Max", CGSize(width: 440, height: 956), EdgeInsets(top: 62, leading: 0, bottom: 34, trailing: 0), 62),
      ("iPhone 16", CGSize(width: 393, height: 852), EdgeInsets(top: 59, leading: 0, bottom: 34, trailing: 0), 55),
      ("iPhone 16e", CGSize(width: 390, height: 844), EdgeInsets(top: 47, leading: 0, bottom: 34, trailing: 0), 47),
      ("iPhone 13 mini", CGSize(width: 375, height: 812), EdgeInsets(top: 50, leading: 0, bottom: 34, trailing: 0), 44),
    ]
    for (name, size, insets, round) in phones {
      guard let r = Fit.upright(size, insets, phone: true) else { check(false, "\(name): fills the screen"); continue }
      let fit = Fit(size, insets, phone: true, panel: CGRect(origin: .zero, size: size))
      check(fit.asked == r && fit.screen == r && fit.bare == r, "\(name): upright fit unchanged")
      check(r.minX == 0 && r.width == size.width, "\(name): from side to side")
      check(r.minY >= insets.top && size.height - r.maxY >= insets.bottom, "\(name): clear of the camera and the home bar")
      // How far in the round glass reaches at a height `y` from its end.
      func cut(_ y: CGFloat) -> CGFloat { y >= round ? 0 : round - (round * round - (round - y) * (round - y)).squareRoot() }
      check(cut(r.minY) < 0.5 && cut(size.height - r.maxY) < 3, "\(name): the glass leaves the corners")
    }
    let island = EdgeInsets(top: 0, leading: 62, bottom: 20, trailing: 62)
    let wide = CGSize(width: 1024, height: 375)
    check(!Fit(wide, island, phone: false, panel: CGRect(origin: .zero, size: wide)).sideways, "wide iPad window")
    check(Fit.upright(CGSize(width: 375, height: 1024), EdgeInsets(top: 50, leading: 0, bottom: 20, trailing: 0), phone: false) == nil, "a narrow iPad window keeps its margin")
    if failed > 0 { print("\(failed) layout checks failed"); exit(1) }
    print("layout: all checks passed")
  }
}
