import SwiftUI

/// The quick menu while a session shows (core/live/src/ring.rs): on a phone a
/// thumb pulls it in from either side edge, on a Mac ⌘ twice opens it at the
/// pointer, on a TV the remote or a controller opens it in the middle. This
/// holds its state; `RingView` draws it, `ViewerControls` or the TV's
/// `SessionView` does what was chosen.
@MainActor final class QuickMenu: ObservableObject {
  @Published private(set) var ring: RingState
  /// On its way out: drawn a moment longer.
  @Published private(set) var going: RingState?
  /// What the lit spot does.
  var act: (String) -> Void = { _ in }
  /// It opened, waits, or closed without a choice (the first-time steps).
  var told: (Told) -> Void = { _ in }
  enum Told { case opened, waits, took, closed }
  /// ring.rs `Step`, in its order.
  private enum Step: UInt8 { case nothing, opened, lit, waits, take, closed, giveBack }
  /// The computer's own arrangement (`Link.own`).
  var own = OwnBar()
  /// What does nothing on the computer now: Dictate, where it has no dictation.
  var without: Set<String> = []
  private var here: [String] { own.shown.filter { !without.contains($0) } }
  private(set) var spots: [String] = []
  /// The screen it lies on, in window points: its width, and where it may stand.
  var width: CGFloat = 0, room: ClosedRange<CGFloat> = 0...1
  private var turn = 0
  /// Where the waiting ring's names lie, in the order of its spots.
  var names: [CGRect] = []

  init(scale: CGFloat = 1) { ring = live_ring_new(Float(scale)) }
  var shown: Bool { ring.state == .pulled || ring.state == .waiting }
  var waiting: Bool { ring.state == .waiting }
  private var now: Double { CACurrentMediaTime() }

  /// Whether a finger there could pull the menu.
  func near(_ p: CGPoint) -> Bool {
    var r = ring
    return live_ring_down(&r, Float(p.x), Float(p.y), Float(width), Float(room.lowerBound), Float(room.upperBound), 6)
  }
  /// A finger down there. True when it may be a pull.
  func down(_ p: CGPoint) -> Bool {
    spots = here
    var r = ring
    guard live_ring_down(&r, Float(p.x), Float(p.y), Float(width), Float(room.lowerBound), Float(room.upperBound), spots.count) else { return false }
    names = []
    ring = r
    return true
  }
  /// False when the finger was no pull after all.
  func moved(_ at: CGPoint) -> Bool {
    let p = aimed(at)
    var r = ring
    return step(live_ring_moved(&r, Float(p.x), Float(p.y), now), r)
  }
  func up(_ at: CGPoint) -> Bool {
    let p = aimed(at)
    var r = ring
    return step(live_ring_up(&r, Float(p.x), Float(p.y), now), r)
  }
  func point(_ at: CGPoint) {
    guard waiting else { return }
    let p = aimed(at)
    var r = ring
    let s = live_ring_point(&r, Float(p.x), Float(p.y), now)
    _ = step(s, r)
  }
  /// A spot's name beside the waiting ring counts as the spot.
  private func aimed(_ p: CGPoint) -> CGPoint {
    // On the band the icon counts, also under a name that had no room beside it.
    guard waiting, hypot(p.x - ring.middle.x, p.y - ring.middle.y) > 100 * CGFloat(ring.scale), let i = names.firstIndex(where: { $0.contains(p) }), i < Int(ring.count) else { return p }
    let to = ring.icon(i)
    return CGPoint(x: ring.middle.x + to.x, y: ring.middle.y + to.y)
  }
  /// To the neighbour that lies more that way: right and down are 1.
  func arrow(_ dx: Int32, _ dy: Int32) {
    var r = ring
    let s = live_ring_arrow(&r, dx, dy, now)
    _ = step(s, r)
  }
  func turn(_ by: Int32) {
    var r = ring
    let s = live_ring_turn(&r, by, now)
    _ = step(s, r)
  }
  /// A controller's stick, -1...1 each way, down positive.
  func stick(_ x: Float, _ y: Float) {
    var r = ring
    let s = live_ring_stick(&r, x, y, now)
    _ = step(s, r)
  }
  func choose() {
    var r = ring
    let s = live_ring_choose(&r)
    _ = step(s, r)
  }
  /// Taken by a person who can't point (VoiceOver).
  func take(_ i: Int) {
    leave()
    live_ring_close(&ring)
    told(.took)
    act(spots[i])
  }
  /// All round, its middle there.
  func open(at p: CGPoint, in size: CGSize, scale: CGFloat) {
    spots = here
    var r = live_ring_new(Float(scale))
    live_ring_open(&r, Float(p.x), Float(p.y), Float(size.width), Float(size.height), spots.count)
    names = []
    going = nil
    ring = r
    told(.opened)
  }
  /// At a side without a pull.
  func open(left: Bool, y: CGFloat) {
    spots = here
    var r = ring
    live_ring_open_side(&r, left, Float(y), Float(width), Float(room.lowerBound), Float(room.upperBound), spots.count)
    names = []
    going = nil
    ring = r
    told(.opened)
    told(.waits)
  }
  func close() {
    guard ring.state != .closed else { return }
    let was = shown
    if was { leave() }
    live_ring_close(&ring)
    if was { told(.closed) }
  }
  private func leave() {
    going = ring
    turn += 1
    let mine = turn
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.16) { [weak self] in if self?.turn == mine { self?.going = nil } }
  }
  private func step(_ raw: UInt8, _ r: RingState) -> Bool {
    let s = Step(rawValue: raw) ?? .nothing
    if s == .take || s == .closed { leave() }
    ring = r
    switch s {
    case .opened: feel(.soft, 0.9); told(.opened)
    case .lit: if r.lit >= 0 { feel(.light, 0.5) }
    case .waits: told(.waits)
    case .closed: told(.closed)
    case .take:
      feel(.medium, 1)
      told(.took)
      if spots.indices.contains(Int(r.lit)) { act(spots[Int(r.lit)]) }
    case .giveBack: return false
    default: break
    }
    return true
  }
  #if os(iOS)
  private let soft = UIImpactFeedbackGenerator(style: .soft), light = UIImpactFeedbackGenerator(style: .light), medium = UIImpactFeedbackGenerator(style: .medium)
  private enum Kind { case soft, light, medium }
  private func feel(_ k: Kind, _ strength: CGFloat) {
    let g = k == .soft ? soft : k == .light ? light : medium
    g.impactOccurred(intensity: strength)
    g.prepare()
  }
  #else
  private enum Kind { case soft, light, medium }
  private func feel(_ k: Kind, _ strength: CGFloat) {}
  #endif
}

extension RingState {
  /// ring.rs `Phase`, in its order.
  enum State: UInt8 { case closed, perhaps, pulled, waiting }
  var state: State { State(rawValue: phase) ?? .closed }
  var middle: CGPoint { CGPoint(x: CGFloat(x), y: CGFloat(y)) }
  func icon(_ i: Int) -> CGPoint {
    var r = self
    let p = live_ring_icon(&r, i)
    return CGPoint(x: CGFloat(p.x), y: CGFloat(p.y))
  }
  private func points(_ n: Int, _ give: (inout RingState, UnsafeMutablePointer<RingPoint>, Int) -> Int) -> [CGPoint] {
    var r = self
    return [RingPoint](unsafeUninitializedCapacity: n) { b, made in made = give(&r, b.baseAddress!, n) }
      .map { CGPoint(x: CGFloat($0.x), y: CGFloat($0.y)) }
  }
  /// The band's outline round the middle, or wedge `i`'s.
  func outline(_ i: Int?) -> [CGPoint] { points(1024) { r, out, n in live_ring_outline(&r, Int32(i ?? -1), out, n) } }
  var borders: [CGPoint] { points(32) { r, out, n in live_ring_borders(&r, out, n) } }
  func names(_ widths: [CGFloat], height: CGFloat, screen: CGFloat) -> [CGPoint] {
    let w = widths.map { Float($0) }
    return points(widths.count) { r, out, _ in live_ring_names(&r, w, w.count, Float(height), Float(screen), out) }
  }
}

/// A piece of the ring, or all of it, about the middle of its frame.
struct RingBand: Shape {
  let ring: RingState
  var wedge: Int? = nil
  func path(in r: CGRect) -> Path {
    let k = CGFloat(ring.scale), at = ring.outline(wedge)
    var p = Path()
    if at.isEmpty {
      let circle = { (q: CGFloat) in Path(ellipseIn: CGRect(x: r.midX - q * k, y: r.midY - q * k, width: 2 * q * k, height: 2 * q * k)) }
      return circle(100).subtracting(circle(52))
    }
    p.addLines(at.map { CGPoint(x: r.midX + $0.x, y: r.midY + $0.y) })
    p.closeSubpath()
    return p
  }
}

/// How a spot looks and what it is called now.
/// A name with its letter in brackets, where a keyboard is used.
func keyed(_ title: String, _ key: String?) -> String {
  #if os(macOS)
  if let key, !key.isEmpty { return "\(title) (\(key))" } // English
  #endif
  return title
}
struct SpotFace {
  let title: String
  let icon: String
  var ink: Color = .mist
  var dim = false
}

/// The ring in the bar's glass: the same band, icons and logo, bent.
struct RingView: View {
  @ObservedObject var menu: QuickMenu
  let screen: CGSize
  let health: UInt8
  @ObservedObject var audio: ClientAudio
  let face: (String) -> SpotFace
  @Environment(\.accessibilityReduceMotion) private var still
  @Environment(\.accessibilityReduceTransparency) private var plain
  private let line = Color.white.opacity(0.13)

  var body: some View {
    if let r = menu.shown ? menu.ring : menu.going { drawn(r, leaving: !menu.shown) }
  }
  @ViewBuilder private func drawn(_ r: RingState, leaving: Bool) -> some View {
    let k = CGFloat(r.scale), size = 200 * k, out = leaving ? 0 : CGFloat(r.out)
    // It comes in from its edge with the thumb, easing in; a whole one grows.
    let away: CGFloat = r.whole || still ? 0 : (r.left ? -1 : 1) * 190 * k * pow(1 - out, 2)
    ZStack {
      band(r, size: size)
      ForEach(Array(menu.spots.enumerated()), id: \.offset) { i, id in spot(r, i, id) }
      center(r)
      names(r)
    }
    .frame(width: size, height: size)
    .scaleEffect(r.whole && leaving && !still ? 0.94 : 1)
    .opacity(leaving ? 0 : r.whole || still ? 1 : min(1, Double(out) * 2.5))
    .offset(x: away)
    .position(r.middle)
    .animation(leaving ? .easeOut(duration: 0.14) : nil, value: leaving)
    .animation(.interactiveSpring(response: 0.16, dampingFraction: 0.9), value: r.out)
    .environment(\.colorScheme, .dark)
    .transition(r.whole ? .opacity.combined(with: .scale(scale: 0.92)) : .identity)
    .allowsHitTesting(false)
  }
  private func band(_ r: RingState, size: CGFloat) -> some View {
    let shape = RingBand(ring: r), k = CGFloat(r.scale)
    return ZStack {
      Color.clear.modifier(RingGlass(shape: shape, plain: plain))
      if r.lit >= 0 { RingBand(ring: r, wedge: Int(r.lit)).fill(Color.white.opacity(0.2)) }
      Path { p in
        let b = r.borders, m = size / 2
        for i in stride(from: 0, to: b.count - 1, by: 2) where !touches(r, i / 2) {
          p.move(to: CGPoint(x: m + b[i].x, y: m + b[i].y))
          p.addLine(to: CGPoint(x: m + b[i + 1].x, y: m + b[i + 1].y))
        }
      }.stroke(line, lineWidth: max(1, k))
    }
  }
  /// The hairlines beside the lit wedge go, as its own edge shows there.
  private func touches(_ r: RingState, _ border: Int) -> Bool {
    let lit = Int(r.lit), n = Int(r.count)
    return lit >= 0 && (border == lit || border == (r.whole ? (lit + n - 1) % n : lit - 1))
  }
  private func spot(_ r: RingState, _ i: Int, _ id: String) -> some View {
    let p = r.icon(i), k = CGFloat(r.scale), f = face(id), side = 22 * k
    return Group {
      if id == OwnBar.stays {
        FlowMark(state: health == 2 ? .streaming : health == 1 ? .adapting : .lost, height: 17 * k)
          #if !os(tvOS)
          .overlay(alignment: .topTrailing) { MicDot(audio: audio).offset(x: 5, y: -4) }
          #endif
      } else if let s = menu.own.shortcut(id) {
        ShortcutIcon(shortcut: s, size: side)
      } else {
        BarIcon(name: f.icon).frame(width: side, height: side)
      }
    }
    .foregroundStyle(f.ink).opacity(f.dim ? 0.4 : 1)
    .offset(x: p.x, y: p.y)
  }
  /// The middle closes once a spot was lit, and shows ✕ from then on; before
  /// that, letting go there leaves the menu open.
  private func center(_ r: RingState) -> some View {
    let k = CGFloat(r.scale)
    return ZStack {
      if r.closes {
        Image(systemName: "xmark").font(.system(size: 15 * k, weight: .semibold))
          .foregroundStyle(Color.mist.opacity(r.lit < 0 ? 1 : 0.8))
          .frame(width: 40 * k, height: 40 * k)
          .background(Circle().fill(Color.black.opacity(0.55)))
          .transition(.scale(scale: 0.6).combined(with: .opacity))
      }
    }.animation(.easeOut(duration: 0.12), value: r.closes)
  }
  /// Under the thumb only the lit spot has its name, above the ring where no
  /// hand is. A waiting ring has all of them.
  @ViewBuilder private func names(_ r: RingState) -> some View {
    #if os(tvOS)
    let most: CGFloat = 2.1 // Read from the sofa.
    #else
    let most: CGFloat = 1.3
    #endif
    let k = CGFloat(r.scale), type = CGFloat(13) * max(1, min(most, k)), high = (type * 1.95).rounded()
    let faces = menu.spots.map { keyed(face($0).title, RingSpot(rawValue: $0)?.key) }
    if r.state != .pulled {
      let widths = faces.map { ceil(textWidth($0, type)) + 20 }
      let at = r.names(widths, height: high, screen: screen.width)
      let _ = menu.names = zip(at, widths).map { CGRect(x: r.middle.x + $0.x - $1 / 2, y: r.middle.y + $0.y - high / 2, width: $1, height: high) }
      ForEach(Array(faces.enumerated()), id: \.offset) { i, f in
        label(f, type, high, lit: Int(r.lit) == i).offset(x: at[i].x, y: at[i].y)
      }.transition(.opacity)
    } else if r.lit >= 0, faces.indices.contains(Int(r.lit)) {
      let title = faces[Int(r.lit)], big = type + 3, w = ceil(textWidth(title, big)) + 28
      let x = min(max(r.middle.x, w / 2 + 8), screen.width - w / 2 - 8) - r.middle.x
      label(title, big, high + 8, lit: false).offset(x: x, y: -(100 * k + 12 + (high + 8) / 2))
    }
  }
  private func label(_ s: String, _ type: CGFloat, _ high: CGFloat, lit: Bool) -> some View {
    Text(s).font(.system(size: type, weight: .medium)).foregroundStyle(lit ? Color.abyss : Color.mist).lineLimit(1).fixedSize()
      .padding(.horizontal, high * 0.38).frame(height: high)
      .background(Capsule().fill(lit ? Color.mist : Color(white: 0.1).opacity(0.82)))
      .overlay(Capsule().strokeBorder(.white.opacity(lit ? 0 : 0.14), lineWidth: 0.5))
  }
  private func textWidth(_ s: String, _ size: CGFloat) -> CGFloat {
    #if !os(macOS)
    (s as NSString).size(withAttributes: [.font: UIFont.systemFont(ofSize: size, weight: .medium)]).width
    #else
    (s as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: size, weight: .medium)]).width
    #endif
  }
}

/// The bar's glass in the ring's shape; solid where glass can't be drawn or isn't wanted.
struct RingGlass<S: Shape>: ViewModifier {
  let shape: S
  let plain: Bool
  func body(content: Content) -> some View {
    if plain || ProcessInfo.processInfo.environment["LAMINAR_FLAT_GLASS"] != nil {
      content.background(shape.fill(Color(red: 0.14, green: 0.15, blue: 0.16).opacity(plain ? 1 : 0.9)).overlay(shape.stroke(.white.opacity(0.17), lineWidth: 1)))
    } else {
      // A little darker than the bar was: the icons lie over white pages too.
      content.glassEffect(.regular.tint(.black.opacity(0.34)), in: shape)
    }
  }
}

#if os(iOS) || os(macOS)
/// The first session on this device: three steps that show the menu, each done
/// by doing it, however it is done. Only the last one or Skip ends them; what
/// closes the menu before that doesn't. Edit quick menu shows them again.
@MainActor final class Lesson: ObservableObject {
  /// 0: none. 4: all done, and where to find them again.
  @Published private(set) var step = 0
  /// The menu is on the screen.
  @Published private(set) var out = false
  private var waited = false
  private let key = "menu.taught"
  func begin(again: Bool = false) {
    #if FIXTURE && targetEnvironment(simulator)
    if let n = argument("--ui-lesson").flatMap({ Int($0) }) { step = n; return }
    if !again { return }
    #endif
    if again || !UserDefaults.standard.bool(forKey: key) { step = 1 }
  }
  func end() {
    withAnimation(.easeOut(duration: 0.2)) { step = 0 }
    UserDefaults.standard.set(true, forKey: key)
  }
  func told(_ what: QuickMenu.Told) {
    let was = step
    out = what == .opened || what == .waits
    switch what {
    case .opened: waited = false
    case .waits: waited = true
    case .took, .closed: break
    }
    guard was > 0 else { return }
    switch (was, what) {
    case (1, .waits), (1, .took), (1, .closed): step = 2
    case (2, .took): step = 3
    case (3, .took) where !waited:
      step = 4
      UserDefaults.standard.set(true, forKey: key)
    default: break
    }
  }
}

/// At the edges, where a thumb would be: an arrow that slides in, for as long as
/// the steps ask for a pull. The two take turns, left then right, since either
/// one opens the menu (never both at once).
struct PullSigns: View {
  let screen: CGRect
  @Environment(\.accessibilityReduceMotion) private var still
  var body: some View {
    PhaseAnimator(still ? [1] : [0, 1, 2, 3, 4, 5]) { phase in
      ZStack {
        sign(left: true, phase: still ? 1 : phase < 3 ? phase : 0)
        sign(left: false, phase: still ? 1 : phase >= 3 ? phase - 3 : 0)
      }
    } animation: { phase in phase % 3 == 0 ? .linear(duration: 0.01) : .easeInOut(duration: 0.7) }
    .allowsHitTesting(false).accessibilityHidden(true)
  }
  private func sign(left: Bool, phase: Int) -> some View {
    Image(systemName: left ? "chevron.compact.right" : "chevron.compact.left")
      .font(.system(size: 40, weight: .semibold)).foregroundStyle(Color.flow)
      .frame(width: 34, height: 96)
      .background(.black.opacity(0.55), in: Capsule())
      .overlay { Capsule().strokeBorder(Color.flow.opacity(0.6), lineWidth: 1) }
      .opacity(phase == 1 ? 1 : 0)
      .offset(x: (left ? 1 : -1) * CGFloat(phase) * 26)
      .position(x: left ? screen.minX + 6 : screen.maxX - 6, y: screen.midY)
  }
}

struct LessonCard: View {
  @ObservedObject var lesson: Lesson
  private var words: (String, String) {
    switch lesson.step {
    case 1: (T("Open the quick menu"), T("Slide in from the left or right edge, then let go."))
    case 2 where !lesson.out: (T("Tap a spot"), T("Slide in again and let go, then tap a spot."))
    case 2: (T("Tap a spot"), T("Tap Laminar for more controls. Tap the center or outside to close."))
    case 3: (T("Or do it in one motion"), T("Slide in, keep sliding to a spot, and let go."))
    default: (T("That’s the quick menu"), T("To see these steps again, tap Laminar, then Edit quick menu."))
    }
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(words.0).font(.system(size: 17, weight: .semibold))
      Text(words.1).font(.system(size: 15)).foregroundStyle(Color.mist.opacity(0.8)).fixedSize(horizontal: false, vertical: true)
      HStack(spacing: 6) {
        ForEach(1..<4) { i in Circle().fill(i == lesson.step || lesson.step > 3 ? Color.flow : Color.white.opacity(0.25)).frame(width: 6, height: 6) }
        Spacer()
        Button(lesson.step > 3 ? T("Done") : T("Skip")) { lesson.end() }.font(.system(size: 15, weight: .semibold)).tint(.flow)
          .frame(minWidth: 44, minHeight: 32, alignment: .trailing).contentShape(Rectangle())
      }
    }
    .padding(.horizontal, 16).padding(.top, 13).padding(.bottom, 5).frame(width: 300)
    .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 24)).environment(\.colorScheme, .dark)
    .accessibilityElement(children: .contain)
  }
}
#endif
