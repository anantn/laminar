import SwiftUI

/// Where the picture lies on a screen, and what to ask the computer for.
/// Pure, so LayoutTests.swift checks it without an app.
struct Fit {
  /// The desktop request and the keyboard-free fit stay fixed while typing.
  let asked, bare, screen: CGRect
  let sideways: Bool
  private var uprightFoot: CGFloat?

  init(_ size: CGSize, _ edges: EdgeInsets, phone: Bool, panel: CGRect, covered: CGFloat = 0) {
    // Use the whole window to tell a phone from the Duo, even when half open.
    let side = max(edges.leading, edges.trailing)
    sideways = phone && size.width > size.height * 1.9 && side > 0 && 2 * side < size.width
    if sideways {
      // The larger inset clears both the camera and the full corner radius
      // whichever way up the phone is. Only the keyboard covers the foot.
      bare = CGRect(x: side, y: 0, width: size.width - 2 * side, height: size.height)
    } else if let upright = Self.upright(size, edges, phone: phone) {
      bare = upright
      uprightFoot = size.height - upright.maxY
    } else {
      // Preserve the desktop sizes from when a bar lay below the picture.
      // Intersect in window coordinates so the home inset never moves the hinge.
      let floor = Self.floor(panel: panel, window: size, home: edges.bottom)
      func shown(_ bottom: CGFloat) -> CGRect {
        let usable = CGRect(x: 0, y: 0, width: size.width, height: max(1, size.height - bottom))
        return Self.shown(panel.intersection(usable), in: size)
      }
      bare = shown(edges.bottom)
      asked = Self.asked(bare, floor: floor, strip: 63)
      screen = covered > edges.bottom ? shown(covered)
        : CGRect(x: bare.minX, y: bare.minY, width: bare.width, height: max(1, floor - bare.minY))
      return
    }
    asked = bare
    screen = CGRect(x: bare.minX, y: bare.minY, width: bare.width,
                    height: max(1, min(bare.height, size.height - covered - bare.minY)))
  }

  /// Allow the rounding of a phone desktop to eight points (a little over
  /// four on the glass). Continue right up to the fitted row, across that gap.
  /// Always check the keyboard-free fit. Scrolling can bring even a
  /// letterboxed desktop up to the camera, but it should keep its black.
  func strips(fitted: CGRect, keyboard: Bool, live: Bool) -> Strips? {
    guard live, let uprightFoot, !fitted.isEmpty,
          abs(fitted.width - bare.width) < 1, abs(fitted.minY - bare.minY) < 2.5,
          abs(fitted.maxY - bare.maxY) < 2.5 else { return nil }
    return keyboard ? Strips(top: bare.minY, bottom: 0)
      : Strips(top: fitted.minY, bottom: uprightFoot + bare.maxY - fitted.maxY)
  }

  /// Keep core's readable height, but a nearby standard mode (1360×768 on
  /// the 18 Pro) would leave another band on each side. Round down to the
  /// host's step so the picture always reaches the bottom.
  func desktopWidth(_ width: Int, height: Int) -> Int {
    sideways ? Int(CGFloat(height) * asked.width / asked.height) / 8 * 8 : width
  }

  /// Kept from every edge of the device's screen. A square corner clears a
  /// rounded one of radius R from about 0.3 R; iPhones' are about 55 pt.
  static let margin: CGFloat = 17
  /// The picture's own corners, small enough to cut nothing that matters.
  static let corner: CGFloat = 6
  /// The picture on an upright iPhone: from side to side, from under the camera
  /// to above the home bar. Its corners need no margin there: the camera's inset is as
  /// high as the glass is round, and 44 pt above the lower edge the glass is
  /// within 3 pt of its side. Nil on every other screen: sideways, the Duo, an iPad, a
  /// phone with a home button.
  static func upright(_ size: CGSize, _ i: EdgeInsets, phone: Bool) -> CGRect? {
    guard phone, i.top >= 44, i.bottom > 0, size.height > size.width * 1.9 else { return nil }
    let foot = max(i.bottom, 34) + 10
    return CGRect(x: 0, y: i.top, width: size.width, height: size.height - i.top - foot)
  }
  /// `rect` (inside a screen of `size`) clear of the screen's edges by `margin`.
  static func shown(_ rect: CGRect, in size: CGSize) -> CGRect {
    let x0 = max(rect.minX, margin), y0 = max(rect.minY, margin)
    let x1 = min(rect.maxX, size.width - margin), y1 = min(rect.maxY, size.height - margin)
    return CGRect(x: x0, y: y0, width: max(1, x1 - x0), height: max(1, y1 - y0))
  }
  /// The part of the screen to ask the computer's desktop for: all of it
  /// less a strip below for the bar. A desktop of the screen's own shape
  /// would leave no black, and the bar would lie over the picture.
  static func asked(_ display: CGRect, floor: CGFloat, strip: CGFloat) -> CGRect {
    let height = floor - strip - display.minY
    guard height > strip else { return display }
    return CGRect(x: display.minX, y: display.minY, width: display.width, height: height)
  }
  /// How far down the bar's strip reaches: the screen's edge less 4 pt where iOS
  /// has a home bar, so the bar's bottom sits 12 pt above the edge with the
  /// home indicator under it (home then takes two swipes during a session);
  /// the usual margin where there is none; the hinge for the top half.
  static func floor(panel: CGRect, window: CGSize, home: CGFloat) -> CGFloat {
    if panel.maxY < window.height - 0.5 { return panel.maxY }
    return window.height - (home > 0 ? 4 : margin)
  }
  /// The largest rectangle of the stream's shape inside `screen`, centred.
  static func rect(in screen: CGRect, stream: CGSize) -> CGRect {
    guard screen.width > 1, screen.height > 1, stream.width > 0, stream.height > 0 else { return screen }
    let k = min(screen.width / stream.width, screen.height / stream.height)
    let w = stream.width * k, h = stream.height * k
    return CGRect(x: screen.midX - w / 2, y: screen.midY - h / 2, width: w, height: h)
  }
}

struct Strips: Equatable {
  let top, bottom: CGFloat

  /// Keep the same Metal view while the keyboard moves. Only the clip
  /// above the keys gets shorter. Touches still use the old picture frame.
  func picture(in bounds: CGRect) -> CGRect {
    CGRect(x: 0, y: top, width: bounds.width, height: max(1, bounds.height - top - bottom))
  }

  /// In drawable pixels, extend the viewport as far as the desktop goes.
  /// Keep each desktop row at the same place and scale in the larger view.
  func viewport(height: Int, points: CGFloat, view: SIMD4<Float>) -> (rows: Range<Int>, view: SIMD4<Float>) {
    let density = CGFloat(height) / points
    let start = Int((top * density).rounded())
    // Round the height once. Rounding both margins separately can change
    // the scale by a pixel when the keyboard moves a fractional margin.
    let h = Float(max(1, ((points - top - bottom) * density).rounded()))
    let span = h * view.w
    let first = Float(start) + h / 2 - view.y * span
    let lo = max(0, Int(first.rounded()))
    let hi = min(height, Int((first + span).rounded()))
    guard hi > lo else { return (0..<height, view) }
    let centre = (Float(lo + hi) / 2 - first) / span
    return (lo..<hi, SIMD4(view.x, centre, view.z, span / Float(hi - lo)))
  }
}
