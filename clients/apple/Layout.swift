import SwiftUI

/// Where the picture lies on a screen, and what to ask the computer for.
/// Pure, so LayoutTests.swift checks it without an app.
enum Fit {
  /// Kept from every edge of the device's screen. A square corner clears a
  /// rounded one of radius R from about 0.3 R; iPhones' are about 55 pt.
  static let margin: CGFloat = 17
  /// The picture's own corners, small enough to cut nothing that matters.
  static let corner: CGFloat = 6
  /// `rect` (inside a screen of `size`) clear of the screen's edges by `margin`.
  static func shown(_ rect: CGRect, in size: CGSize) -> CGRect {
    let x0 = max(rect.minX, margin), y0 = max(rect.minY, margin)
    let x1 = min(rect.maxX, size.width - margin), y1 = min(rect.maxY, size.height - margin)
    return CGRect(x: x0, y: y0, width: max(1, x1 - x0), height: max(1, y1 - y0))
  }
  /// The largest rectangle of the stream's shape inside `screen`, centred.
  /// The insets the picture keeps clear of: the home bar only. The picture
  /// runs under the Duo's camera on the folded screen where iOS keeps a whole column clear for a 71 pt circle;
  /// the 17 pt margin keeps every corner outside the camera's spot.
  static func clear(_ i: EdgeInsets) -> EdgeInsets {
    EdgeInsets(top: 0, leading: 0, bottom: i.bottom, trailing: 0)
  }
  /// The part of the screen to ask the computer's desktop for: all of it
  /// less a strip below for the bar (the picture at the
  /// top, the bar in the black below it). A desktop of the screen's own shape
  /// would leave no black, and the bar would lie over the picture.
  static func asked(_ display: CGRect, floor: CGFloat, strip: CGFloat) -> CGRect {
    let height = floor - strip - display.minY
    guard height > strip else { return display }
    return CGRect(x: display.minX, y: display.minY, width: display.width, height: height)
  }
  /// How far down the bar's strip reaches (the bar
  /// lower, the room for the desktop): the screen's edge less 4 pt where iOS
  /// has a home bar, so the bar's bottom sits 12 pt above the edge with the
  /// home indicator under it (home then takes two swipes during a session);
  /// the usual margin where there is none; the hinge for the top half.
  static func floor(panel: CGRect, window: CGSize, home: CGFloat) -> CGFloat {
    if panel.maxY < window.height - 0.5 { return panel.maxY }
    return window.height - (home > 0 ? 4 : margin)
  }
  static func rect(in screen: CGRect, stream: CGSize) -> CGRect {
    guard screen.width > 1, screen.height > 1, stream.width > 0, stream.height > 0 else { return screen }
    let k = min(screen.width / stream.width, screen.height / stream.height)
    let w = stream.width * k, h = stream.height * k
    return CGRect(x: screen.midX - w / 2, y: screen.midY - h / 2, width: w, height: h)
  }
}
