import Foundation

extension SteamPad.State {
  var leftTouch: SIMD2<Int16>? { buttons & Self.names[22].bit != 0 ? leftPad : nil }
  var rightTouch: SIMD2<Int16>? { buttons & Self.names[23].bit != 0 ? rightPad : nil }

  // Same dead zone and screen coordinates as the ring's ordinary stick.
  var point: (Float, Float)? {
    for case let v? in [left, right, leftTouch, rightTouch] {
      let x = Float(v.x) / 32767, y = -Float(v.y) / 32767
      if hypot(x, y) > 0.3 { return (x, y) }
    }
    return nil
  }
}

enum SteamMove: String {
  case left, right, up, down

  init(_ x: Int, _ y: Int) {
    self = abs(x) > abs(y) ? (x > 0 ? .right : .left) : (y > 0 ? .up : .down)
  }

  func next(from here: CGRect, among frames: [CGRect]) -> Int? {
    var best: (index: Int, rank: (Int, CGFloat))?
    let horizontal = self == .left || self == .right
    for (i, r) in frames.enumerated() where !r.isEmpty {
      switch self {
      case .left: guard r.midX < here.minX else { continue }
      case .right: guard r.midX > here.maxX else { continue }
      case .up: guard r.midY < here.minY else { continue }
      case .down: guard r.midY > here.maxY else { continue }
      }
      let aligned = horizontal ? r.minY < here.maxY && r.maxY > here.minY
                               : r.minX < here.maxX && r.maxX > here.minX
      let rank: (Int, CGFloat) = (aligned ? 0 : 1, hypot(r.midX - here.midX, r.midY - here.midY))
      if best == nil || rank < best!.rank { best = (i, rank) }
    }
    return best?.index
  }
}

struct SteamMenu {
  private var repeatAt: Double?
  private var fingers = [SIMD2<Int>?](repeating: nil, count: 2)

  mutating func sample(_ state: SteamPad.State, at now: Double, move: (SteamMove) -> Void) {
    // The original stick already sends arrows in keyboard mode.
    if !state.classic {
      func radius(_ v: SIMD2<Int16>) -> Double { hypot(Double(v.x), Double(v.y)) / 32767 }
      let left = radius(state.left), right = radius(state.right)
      let length = max(left, right)
      if length < 0.35 { repeatAt = nil }
      if length > 0.5 && now >= (repeatAt ?? now) {
        let v = left > right ? state.left : state.right
        move(SteamMove(Int(v.x), Int(v.y)))
        repeatAt = now + (repeatAt == nil ? 0.4 : 0.12)
      }
    }
    for (i, touch) in [state.leftTouch, state.rightTouch].enumerated() {
      guard let touch else { fingers[i] = nil; continue }
      let p = SIMD2<Int>(Int(touch.x), Int(touch.y))
      guard let start = fingers[i] else { fingers[i] = p; continue }
      let x = p.x - start.x, y = p.y - start.y
      let distance = max(abs(x), abs(y))
      guard distance >= 14000 else { continue }
      for _ in 0..<(distance / 14000) { move(SteamMove(x, y)) }
      // Carry the unused travel on the dominant axis only.
      fingers[i] = abs(x) > abs(y) ? [p.x - x % 14000, p.y] : [p.x, p.y - y % 14000]
    }
  }
}

/// The quick menu reads the controller itself. Its keyboard mode would only
/// send arrows, slowly, and the original one stops its reports there.
struct SteamRing {
  enum Act: Equatable { case point(Float, Float), move(SteamMove), choose, close }
  private static let arrows: [(bit: UInt32, move: SteamMove)] =
    [(0x2000, .up), (0x400, .down), (0x1000, .left), (0x800, .right)]
  private static let choose: UInt32 = 0x1 | 0x4000000 | 0x400000  // A, a press on a pad
  private static let close: UInt32 = 0x2 | 0x40 | 0x4000  // B, Menu, View
  private var before: UInt32?
  private var held: UInt32 = 0
  private var repeatAt = 0.0

  /// A choice counts when its button is let go, so that no press is left for
  /// the game, or for the keyboard mode of the page that opens.
  mutating func sample(_ state: SteamPad.State, at now: Double) -> Act? {
    var state = state
    for (i, bit) in [UInt32(0x4000000), 0x400000].enumerated()
    where state.pressure[i] > (held & bit == 0 ? 3000 : 2000) { state.buttons |= bit }
    // What was held when the menu opened belongs to the desktop or the game.
    before = (before ?? state.buttons) & state.buttons
    state.buttons &= ~before!
    let was = held
    held = state.buttons
    func released(_ mask: UInt32) -> Bool { was & mask != 0 && held & mask == 0 }
    if released(Self.close) { return .close }
    if released(Self.choose) { return .choose }
    if let (x, y) = state.point { return .point(x, y) }
    guard let arrow = Self.arrows.first(where: { held & $0.bit != 0 }) else { return nil }
    let fresh = was & arrow.bit == 0
    guard fresh || now >= repeatAt else { return nil }
    repeatAt = now + (fresh ? 0.4 : 0.12)
    return .move(arrow.move)
  }
}

#if os(tvOS)
import SwiftUI
#if FIXTURE && targetEnvironment(simulator)
import notify
#endif

/// tvOS moves its focus only for an environment that holds it now, so the
/// whole app sits in a controller that can name the next item.
struct SteamRoot<Content: View>: UIViewControllerRepresentable {
  @ViewBuilder let content: () -> Content
  func makeUIViewController(context: Context) -> SteamHost {
    SteamHost(rootView: root(context))
  }
  func updateUIViewController(_ host: SteamHost, context: Context) {
    host.rootView = root(context)
  }
  private func root(_ context: Context) -> AnyView {
    AnyView(content().environment(\.scenePhase, context.environment.scenePhase))
  }
}
final class SteamHost: UIHostingController<AnyView> {
  static weak var shared: SteamHost?
  private var wanted: UIFocusItem?
  override var preferredFocusEnvironments: [UIFocusEnvironment] {
    wanted.map { [$0] } ?? super.preferredFocusEnvironments
  }
  override func viewDidLoad() {
    super.viewDidLoad()
    Self.shared = self
  }
  func focus(_ item: UIFocusItem) {
    wanted = item
    setNeedsFocusUpdate()
    updateFocusIfNeeded()
    wanted = nil
  }
}

struct SteamFocus: ViewModifier {
  let enabled: Bool
  @Environment(\.scenePhase) private var phase

  func body(content: Content) -> some View {
    content.task(id: enabled && phase == .active) {
      guard enabled, phase == .active, !Task.isCancelled else { return }
      #if FIXTURE && targetEnvironment(simulator)
      // The test posts each move, so it can look at every row before the next one.
      if CommandLine.arguments.contains("--steam-moves") {
        let moves = [SteamMove.up, .down, .left, .right].map { move in
          var token: Int32 = 0, posted: Int32 = 0
          notify_register_check("in.kix.laminar.steam.\(move.rawValue)", &token)
          notify_check(token, &posted) // The first answer is always yes.
          return (move, token)
        }
        defer { moves.forEach { notify_cancel($0.1) } }
        while !Task.isCancelled {
          for (move, token) in moves {
            var posted: Int32 = 0
            if notify_check(token, &posted) == NOTIFY_STATUS_OK, posted != 0 { Self.move(move) }
          }
          try? await Task.sleep(for: .milliseconds(16))
        }
      }
      #else
      guard SteamPad.allowed else { return }
      let pad = SteamPad.shared
      pad.start()
      pad.rest(true)
      defer { pad.stop() }
      while !Task.isCancelled {
        var menu = SteamMenu()
        while !Task.isCancelled, let state = pad.menuState {
          menu.sample(state, at: CACurrentMediaTime(), move: Self.move)
          try? await Task.sleep(for: .milliseconds(16))
        }
        try? await Task.sleep(for: .milliseconds(100))
      }
      #endif
    }
  }

  private static func move(_ direction: SteamMove) {
    guard let scene = UIApplication.shared.connectedScenes.first(where: { $0.activationState == .foregroundActive }) as? UIWindowScene,
          let window = scene.keyWindow, let system = UIFocusSystem.focusSystem(for: window),
          let current = system.focusedItem else { return }

    var seen = Set<ObjectIdentifier>()
    var items: [(item: UIFocusItem, frame: CGRect)] = []
    var here: CGRect?
    func collect(_ environment: UIFocusEnvironment) {
      guard let container = environment.focusItemContainer,
            seen.insert(ObjectIdentifier(container)).inserted else { return }
      let space = container.coordinateSpace
      // A hosting view may also supply the next row beyond its bounds.
      var area = space.bounds.insetBy(dx: -window.bounds.width, dy: -window.bounds.height)
      if let scroll = container as? UIFocusItemScrollableContainer {
        area = area.union(CGRect(origin: .zero, size: scroll.contentSize))
      }
      for item in container.focusItems(in: area) {
        if item is Surface { continue }
        if let view = item as? UIView, view.isHidden || view.alpha <= 0.01 || !view.isUserInteractionEnabled { continue }
        // A menu's button on tvOS 26 gives its frame in a view of its own, so all would lie at 0, 0.
        let frame = (item as? UIView).map { $0.convert($0.bounds, to: window) } ?? space.convert(item.frame, to: window)
        if item === current {
          here = frame
        } else if item.canBecomeFocused {
          items.append((item, frame))
        } else {
          collect(item)
        }
      }
    }
    // Stay inside a presented sheet.
    var parent = current.parentFocusEnvironment
    while let environment = parent {
      collect(environment)
      if environment === window || (environment as? UIViewController)?.presentingViewController != nil { break }
      parent = environment.parentFocusEnvironment
    }
    guard let here, let index = direction.next(from: here, among: items.map(\.frame)) else { return }
    let target = items[index]
    var frame = target.frame
    parent = target.item.parentFocusEnvironment
    while let environment = parent {
      if let scroll = environment as? UIScrollView {
        let rect = window.convert(frame, to: scroll)
        scroll.scrollRectToVisible(rect, animated: false)
        frame = scroll.convert(rect, to: window)
      }
      parent = environment.parentFocusEnvironment
    }
    SteamHost.shared?.focus(target.item)
  }
}
#endif
