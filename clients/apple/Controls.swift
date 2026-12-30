import SwiftUI
import GameController
#if os(iOS)
import PhotosUI
#endif

#if os(iOS)
// The key bar above the on-screen keyboard. Ten keys on the keyboard's own
// grid, so its columns line up with q…p and it looks like the keyboard's
// top row: the four modifiers (held for the next key; double tap locks),
// Esc, Tab, the arrows as a Mac's inverted T, and More. More swaps in a
// second page (forward delete, Home, End, Page Up and Down, F1–F12).
// Holding ⌘ (Win on a Windows computer) presses it alone, for Spotlight-
// style launchers or the Start menu, so that needs no key of its own.

/// The system keyboard's key grid at this width: the margin before q and
/// the gap between keys, as fractions of the keyboard's width. iOS lays its
/// letters out differently for each shape, so these are measured from iOS
/// 27 on the Duo, in each of its four keyboards; other widths use the
/// phone-shaped layout.
struct KeyGrid {
  let inset: CGFloat
  let gap: CGFloat
  let key: CGFloat
  // Width in points: (margin, gap) as fractions of it.
  private static let measured: [(CGFloat, CGFloat, CGFloat)] = [
    (466, 0.0143, 0.0143),  // folded
    (678, 0.118, 0.0114),  // folded, turned
    (669, 0.027, 0.0141),  // open, turned
    (951, 0.09, 0.0115),  // open
  ]
  init(width: CGFloat, keyboard: CGRect = .null, columns: Int = 10) {
    let near = keyboard.isNull || abs(keyboard.width - width) < 2
    let shape = Self.measured.first { near && abs($0.0 - width) < 4 }
    let (margin, between) = shape.map { ($0.1, $0.2) } ?? (0.0143, 0.0143)
    (inset, gap) = (width * margin, width * between)
    key = max(20, (width - 2 * inset - CGFloat(columns - 1) * gap) / CGFloat(columns))
  }
}

private let keyFill = Color(white: 0.28)
private let keyLit = Color.flow

// Use UIKit's tap count. SwiftUI Button can coalesce two fast releases,
// losing the lock even though a double tap landed.
private struct ModifierKey: UIViewRepresentable {
  @ObservedObject var link: Link
  let index: Int

  final class Key: UIButton {
    weak var link: Link?
    @objc func pressed(_ sender: UIButton, event: UIEvent) {
      let taps = event.touches(for: self)?.first?.tapCount ?? 1
      link?.toggleModifier(UInt16(1 << tag), doubleTap: taps == 2)
    }
    // ⌘ or Win held: the key by itself.
    @objc func held(_ press: UILongPressGestureRecognizer) {
      guard press.state == .began, let link else { return }
      UIImpactFeedbackGenerator(style: .medium).impactOccurred()
      link.key(55, special: true)
    }
  }

  func makeUIView(context: Context) -> Key {
    let button = Key(type: .custom)
    button.link = link
    button.tag = index
    button.layer.cornerRadius = 8
    button.addTarget(button, action: #selector(Key.pressed), for: .touchUpInside)
    if index == 0 {
      button.addGestureRecognizer(UILongPressGestureRecognizer(target: button, action: #selector(Key.held)))
    }
    return button
  }

  func updateUIView(_ button: Key, context: Context) {
    let bit = UInt16(1 << index)
    let locked = link.locked & bit != 0
    let on = link.modifiers & bit != 0
    let label = link.modifierLabels[index]
    button.setTitle(label, for: .normal)
    button.setTitleColor(on ? .black : .white, for: .normal)
    button.titleLabel?.font = .systemFont(ofSize: label.count > 1 ? 14 : 19, weight: .medium)
    button.backgroundColor = on ? UIColor(Color.flow) : UIColor(keyFill)
    button.accessibilityLabel = link.modifierNames[index]
    button.accessibilityValue = locked ? T("Locked") : on ? T("On") : T("Off")
    if index == 0 {
      button.accessibilityHint = link.remoteWindows
        ? T("Tap once for the next key. Double-tap to lock it. Touch and hold to open the Start menu.")
        : T("Tap once for the next key. Double-tap to lock it. Touch and hold to press this key alone.")
      button.accessibilityCustomActions = [UIAccessibilityCustomAction(
        name: link.remoteWindows ? T("Open the Start menu") : T("Press Command by itself")
      ) { [weak link] _ in link?.key(55, special: true); return true }]
    }
  }
}

private let functionCodes: [UInt16] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]

/// A key of the bar. One that repeats acts on touch down and again while
/// held, like a hardware arrow or delete key; the others act on release.
struct RepeatKey<Label: View>: View {
  var repeats = false
  let action: () -> Void
  /// A computer key: down while the finger is on it, up when it lifts or the
  /// key goes away; one that repeats goes down again while held.
  var hold: ((Bool) -> Void)? = nil
  @ViewBuilder let label: Label
  @State private var timer: Timer?
  @State private var down = false
  var body: some View {
    label
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .background(down ? Color(white: 0.42) : keyFill, in: RoundedRectangle(cornerRadius: 8))
      .contentShape(Rectangle())
      .gesture(DragGesture(minimumDistance: 0)
        .onChanged { _ in
          guard !down else { return }
          down = true
          if let hold {
            hold(true)
            guard repeats else { return }
            timer = Timer.scheduledTimer(withTimeInterval: 0.45, repeats: false) { _ in
              timer = Timer.scheduledTimer(withTimeInterval: 0.07, repeats: true) { _ in hold(true) }
            }
            return
          }
          guard repeats else { return }
          action()
          timer = Timer.scheduledTimer(withTimeInterval: 0.45, repeats: false) { _ in
            timer = Timer.scheduledTimer(withTimeInterval: 0.07, repeats: true) { _ in action() }
          }
        }
        .onEnded { end in
          if let hold { if down { hold(false) } }
          else if !repeats && abs(end.translation.width) < 30 && abs(end.translation.height) < 30 { action() }
          down = false
          timer?.invalidate()
          timer = nil
        })
      .onDisappear {
        if down, let hold { hold(false) }
        down = false
        timer?.invalidate()
        timer = nil
      }
      .accessibilityElement(children: .combine)
      .accessibilityAddTraits(.isButton)
      .accessibilityAction { action() }
  }
}

struct ModifierRow: View {
  @ObservedObject var link: Link
  /// Above the phone's own keyboard: a key that hides it takes ⇧'s place,
  /// since that keyboard has its own; ⇧ (still needed to select with the
  /// arrows or for ⇧⌘ shortcuts, which the phone's ⇧ can't send) moves
  /// behind More. Without a keyboard (half open, the expanded row) ⇧ stays.
  var hide: (() -> Void)? = nil
  @State private var page = 0
  private func modifier(_ i: Int) -> some View {
    ModifierKey(link: link, index: i)
      .overlay(alignment: .topTrailing) {
        if link.locked & UInt16(1 << i) != 0 {
          Image(systemName: "lock.fill").font(.system(size: 7, weight: .bold))
            .foregroundStyle(.black.opacity(0.6)).padding(4).allowsHitTesting(false)
        }
      }
  }
  private var windows: Bool { link.remoteWindows }
  private func tap(_ code: UInt16) { link.key(code, special: true) }
  private func text(_ s: String) -> some View {
    Text(s).font(.system(size: 14, weight: .medium)).lineLimit(1).minimumScaleFactor(0.7)
  }
  private func icon(_ name: String, _ size: CGFloat = 15) -> some View {
    Image(systemName: name).font(.system(size: size, weight: .semibold))
  }
  private func key(_ label: some View, _ name: String, _ code: UInt16, repeats: Bool = false) -> some View {
    RepeatKey(repeats: repeats, action: { tap(code) }, hold: { link.keyHold(code, down: $0) }) { label }
      .accessibilityLabel(name)
  }
  private func turn(_ to: Int, _ label: some View, _ name: String) -> some View {
    Button { withAnimation(.easeOut(duration: 0.15)) { page = to } } label: {
      label.frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(white: 0.2), in: RoundedRectangle(cornerRadius: 8))
        .contentShape(Rectangle())
    }.buttonStyle(.plain).accessibilityLabel(name)
  }
  /// The inverted T: ← and → full height, ↑ over ↓ in one column.
  private var arrows: some View {
    VStack(spacing: 2) {
      key(icon("arrowtriangle.up.fill", 9), T("Up"), 126, repeats: true)
      key(icon("arrowtriangle.down.fill", 9), T("Down"), 125, repeats: true)
    }
  }
  var body: some View {
    GeometryReader { geo in
      let grid = KeyGrid(width: geo.size.width, keyboard: link.keyboardFrame)
      HStack(spacing: grid.gap) {
        switch page {
        case 1:
          turn(0, icon("chevron.left"), T("Back"))
          if hide != nil { modifier(3) }
          key(icon("delete.right"), T("Forward Delete"), 117, repeats: true)
          key(text(T("Home")), T("Home"), 115)
          key(text(T("End")), T("End"), 119)
          if hide != nil {
            VStack(spacing: 2) {
              key(text(T("PgUp")).font(.system(size: 11, weight: .medium)), T("Page Up"), 116, repeats: true)
              key(text(T("PgDn")).font(.system(size: 11, weight: .medium)), T("Page Down"), 121, repeats: true)
            }
          } else {
            key(text(T("PgUp")), T("Page Up"), 116, repeats: true)
            key(text(T("PgDn")), T("Page Down"), 121, repeats: true)
          }
          key(icon("arrowtriangle.left.fill", 11), T("Left"), 123, repeats: true)
          arrows
          key(icon("arrowtriangle.right.fill", 11), T("Right"), 124, repeats: true)
          turn(2, text("F1–12"), T("Function keys"))
        case 2:
          turn(1, icon("chevron.left"), T("Back")).frame(width: grid.key)
          ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: grid.gap) {
              ForEach(1...12, id: \.self) { n in
                key(text("F\(n)"), "F\(n)", functionCodes[n - 1]).frame(width: grid.key)
              }
            }
          }.clipShape(RoundedRectangle(cornerRadius: 8))
        default:
          ForEach(link.modifierOrder.filter { hide == nil || $0 != 3 }, id: \.self) { modifier($0) }
          key(text(T("Esc")), T("Escape"), 53)
          key(text(T("Tab")), T("Tab"), 48)
          key(icon("arrowtriangle.left.fill", 11), T("Left"), 123, repeats: true)
          arrows
          key(icon("arrowtriangle.right.fill", 11), T("Right"), 124, repeats: true)
          turn(1, icon("ellipsis"), T("More keys"))
          if let hide {
            Button(action: hide) {
              icon("keyboard.chevron.compact.down", 17)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color(white: 0.2), in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel(T("Hide keyboard"))
          }
        }
      }
      .frame(height: 40)
      .padding(.horizontal, grid.inset)
      .frame(width: geo.size.width, height: geo.size.height)
    }
    .frame(height: 50)
    .foregroundStyle(.white)
    .background(Color(white: 0.125), in: RoundedRectangle(cornerRadius: 25))
    // A touch between keys stays in the bar instead of clicking the picture.
    .contentShape(RoundedRectangle(cornerRadius: 25))
    .onTapGesture {}
    .environment(\.colorScheme, .dark)
    #if FIXTURE && targetEnvironment(simulator)
    .onAppear { if let n = argument("--ui-keys-page").flatMap({ Int($0) }) { page = n } }
    #endif
  }
}

#endif

/// In the simulator's test build, where a view was laid out, on standard
/// error ("drawn,NAME,minX,minY,maxX,maxY" in points), so pictures' tests can
/// check that More's right end is the strip's and it sits above it.
struct Drawn: ViewModifier {
  let name: String
  func body(content: Content) -> some View {
    #if FIXTURE && targetEnvironment(simulator)
    content.onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { r in
      FileHandle.standardError.write(Data("drawn,\(name),\(r.minX),\(r.minY),\(r.maxX),\(r.maxY)\n".utf8))
    }
    #else
    content
    #endif
  }
}

/// More's rows on each Apple viewer, in the order and with the names every
/// viewer has (PanelItem, from clients/icons/icons.json "panel"): those it can
/// do now.
extension PanelItem {
  static func mac(screens: Int, toMac: Bool) -> [PanelItem] {
    allCases.filter { $0.on.contains("mac") && ($0 != .screen || screens > 1) && ($0 != .commandCtrl || !toMac) }
  }
  static func phone(keys: Bool, zoomed: Bool, here: Bool, screens: Int, copies: Bool, newer: Bool, command: Bool = false) -> [PanelItem] {
    allCases.filter { item in
      guard item.on.contains("iphone") else { return false }
      switch item {
      case .keys: return keys
      case .commandCtrl: return command
      case .fit: return zoomed
      case .bringHere: return here
      case .screen: return screens > 1
      case .paste: return copies && newer
      case .sendFiles: return copies
      default: return true
      }
    }
  }
}

struct ViewerControls: View {
  @State private var lockedOpen = false
  @ObservedObject var link: Link
  @ObservedObject var menu: QuickMenu
  @Binding var keyboard: Bool
  let screen: CGRect
  /// The whole window's size, which the menu lies on.
  var window: CGSize? = nil
  #if os(macOS)
  @Environment(\.openWindow) private var openWindow
  @Environment(\.dismissWindow) private var dismissWindow
  #endif
  @State private var open = false
  #if os(iOS)
  /// Copied here after the computer last had the newest, as More opened: no row comes or goes under a thumb.
  @State private var newer = false
  /// The computer that photos or files are being chosen for.
  @State private var sendTo: String?
  #endif
  @State private var expanded = false
  @State private var stats = false
  @State private var settings = false
  @State private var hints = false
  @State private var toast: String?
  private var own: OwnBar { link.own }
  @State private var editing = false
  /// The first-time steps that show the menu.
  @StateObject private var lesson = Lesson()
  /// More's height, to keep it beside the ring it came from.
  @State private var moreHigh: CGFloat = 0
  #if os(iOS)
  @State private var choosing = false
  @State private var picking = false
  @State private var photos: [PhotosPickerItem] = []
  #endif
  // The modifier keys sit at the bottom of the picture while the keyboard is up.
  private var keyRow: CGFloat {
    #if os(iOS)
    keyboard && !link.halfOpen ? 52 : 0
    #else
    0
    #endif
  }
  /// Below the camera, where the picture goes up beside it.
  private var top: CGFloat {
    #if os(macOS)
    screen.minY + link.strip
    #else
    screen.minY
    #endif
  }
  /// Where a notice may lie: over the picture, clear of the bar.
  private var sayRoom: (top: CGFloat, bottom: CGFloat) {
    #if os(iOS)
    return (screen.minY + (open || lesson.step > 0 ? 16 : 0), area.maxY - 12)
    #else
    (top + 16, screen.maxY - 16 - (dictating ? 48 : 0) - (toast == nil && link.copying.isEmpty ? 0 : 48))
    #endif
  }
  private var keyboardUp: Bool {
    #if os(iOS)
    keyboard
    #else
    false
    #endif
  }
  private var dictating: Bool {
    link.dictation.on
  }
  private var row: Bool { expanded && !keyboard && !link.halfOpen }
  // The screen above the modifier keys while the keyboard is up.
  private var area: CGRect {
    CGRect(x: screen.minX, y: screen.minY, width: screen.width, height: max(1, screen.height - (keyRow > 0 ? keyRow + 4 : 0)))
  }
  /// The bar's shape, which More and the ring share.
  #if os(iOS)
  private var shape: BarShape { .phone }
  #endif
  /// How a spot looks now. Used by the ring and, for one that was taken off
  /// it, by More.
  private func face(_ id: String) -> SpotFace {
    guard let spot = RingSpot(rawValue: id) else {
      return SpotFace(title: own.shortcut(id)?.title(pc: link.remoteWindows) ?? "", icon: "")
    }
    let title = link.remoteMac ? spot.mac ?? spot.title : spot.title
    switch spot {
    #if os(iOS)
    case .pointer: return SpotFace(title: link.direct ? title : spot.then ?? title, icon: link.direct ? spot.icon : spot.thenIcon ?? spot.icon)
    case .keyboard: return SpotFace(title: keyboard ? spot.then ?? title : title, icon: spot.icon, ink: keyboard ? .flow : .mist)
    #endif
    case .dictate: return SpotFace(title: link.dictation.on ? spot.then ?? title : title, icon: spot.icon, ink: link.dictation.on ? .coral : .mist)
    #if os(macOS)
    case .lockMouse: return SpotFace(title: link.surface?.locks == true ? spot.then ?? title : title, icon: spot.icon)
    case .fullScreen: return SpotFace(title: link.fills ? spot.then ?? title : title, icon: spot.icon)
    #endif
    default: return SpotFace(title: title, icon: spot.icon)
    }
  }
  /// What a spot does.
  private func act(_ id: String) {
    guard let spot = RingSpot(rawValue: id) else {
      if let own = own.shortcut(id) { link.combo(own.keys) }
      return
    }
    switch spot {
    case .laminar: withAnimation(.easeOut(duration: 0.14)) { open = true }
    case .type: break  // Only on Apple TV.
    case .dictate: if link.dictation.ready { link.dictate() } else { toast = T("Dictation isn’t available on \(link.hostName).") }
    case .windows, .escape, .return: link.press(spot: id)
    case .search:
      link.press(spot: id)
      #if os(iOS)
      link.surface?.lookAtSearch()
      // What is searched for has to be typed.
      if !keyboard && !link.halfOpen && GCKeyboard.coalesced == nil {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { keyboard = true }
      }
      #endif
    case .pointer:
      #if os(iOS)
      link.switchMode()
      toast = link.direct
        ? T("Touch: tap to click, swipe to scroll")
        : T("Pointer: slide to move, tap to click")
      #endif
    case .keyboard:
      #if os(iOS)
      keyboardButton()
      #endif
    case .lockMouse:
      #if os(macOS)
      link.surface?.lockToggle()
      #endif
    case .fullScreen:
      #if os(macOS)
      link.surface?.window?.turnFullScreen()
      #endif
    }
  }
  /// The spots that were taken off the ring and that More has no row for.
  private var spare: [RingSpot] {
    RingSpot.allCases.filter { s in
      own.builtIn.contains(s.rawValue) && !own.shown.contains(s.rawValue) && PanelItem(rawValue: s.rawValue) == nil && !menu.without.contains(s.rawValue)
    }
  }
  /// More's rows without those on the ring.
  private func rows(_ all: [PanelItem]) -> [PanelItem] { all.filter { !own.shown.contains($0.rawValue) } }
  private func closeAll() {
    menu.close()
    if open { withAnimation(.easeOut(duration: 0.12)) { open = false } }
  }
  private var screenWords: [Computer.ScreenChoice] {
    // A long name is cut to 16 characters here, as on every viewer.
    let name = link.hostName.count > 16 ? String(link.hostName.prefix(15)) + "\u{2026}" : link.hostName
    return link.selected?.screenChoices(name) ?? []
  }
  /// With how many monitors other windows show beside it.
  private var screenName: String {
    let here = screenWords.first { $0.shown == link.screen }?.short ?? ""
    #if os(macOS)
    let beside = link.further.filter { link.shownBeside.contains($0.id) }.count
    if beside > 0 { return "\(here) +\(beside)" }
    #endif
    return here
  }
  /// Each choice over the line that says what it does. The computer's monitors share
  /// one, which stands once above them. On a Mac the list ends with those that another
  /// window can show.
  @ViewBuilder private var screenMenu: some View {
    let all = screenWords, own = all.filter { $0.shown.screen == .host }
    let choice = { (c: Computer.ScreenChoice, line: Bool) in
      Toggle(isOn: Binding(get: { c.shown == link.screen }, set: { _ in link.setScreen(c.shown) })) {
        Text(c.name)
        if line { Text(c.line) }
      }
    }
    ForEach(own.count > 1 ? all.filter { $0.shown.screen != .host } : all, id: \.self) { choice($0, true) }
    if own.count > 1 { Section(own[0].line) { ForEach(own, id: \.self) { choice($0, false) } } }
    #if os(macOS)
    if !link.further.isEmpty {
      Section(PanelItem.also) {
        ForEach(link.further, id: \.self) { m in
          Toggle(m.name, isOn: Binding(get: { link.shownBeside.contains(m.id) }, set: { on in
            open = false
            let window = BesideWindow(computer: link.streamID, monitor: m)
            if on { openWindow(id: "beside", value: window) } else { dismissWindow(id: "beside", value: window) }
          }))
        }
      }
    }
    #endif
  }
  private func limits(_ title: String) -> some View {
    Picker(title, selection: Binding(get: { link.limit }, set: { link.setLimit($0) })) {
      Text(Bandwidth.label(0)).tag(0)
      Divider()
      ForEach(Bandwidth.limits, id: \.self) { Text(Bandwidth.label($0)).tag($0) }
    }
  }
  private var summary: String {
    let rtt = link.stats.rtt > 0 ? T("\(decimals(link.stats.rtt, 0)) ms") : "–"
    #if os(macOS)
    let size = link.streamHeight > 0 ? "\(link.streamHeight * 16 / 9) × \(link.streamHeight) · " + T("\(max(30, link.gameHz)) fps") : ""
    return [size, rtt].filter { !$0.isEmpty }.joined(separator: " · ")
    #else
    return "\(rtt) · \(link.streamHeight)p\(max(30, link.gameHz))"
    #endif
  }
  private var bandwidth: some View {
    Menu {
      limits(T("Bandwidth")).pickerStyle(.inline)
    } label: {
      Label(link.limit == 0 ? T("Automatic") : T("\(link.limit) Mb/s"), systemImage: "gauge.with.dots.needle.33percent")
    }
  }
  // The mark: 2 all well, 1 rough (yellow), 0 nothing arrives (red).
  private var health: UInt8 { link.health }
  #if os(macOS)
  private var detail: String { PanelItem.detail(rtt: link.stats.rtt, fps: link.stats.fps, mbps: link.stats.kbps / 1000) }
  /// A row's value, as on every viewer: plain, grey, with a small chevron.
  private func panelValue(_ value: String) -> some View {
    HStack(spacing: 3) {
      Text(value)
      Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
    }.foregroundStyle(Color.mist.opacity(0.6)).contentShape(Rectangle())
  }
  /// Its letter stands in brackets after its name, as on the ring.
  private func moreRow(_ title: String, _ key: String?, _ act: @escaping () -> Void) -> some View {
    let rh = shape.row()
    return Button(action: act) {
      HStack {
        Text(keyed(title, key))
        Spacer(minLength: 16)
      }.padding(.horizontal, shape.round).frame(height: rh).contentShape(Rectangle())
    }.buttonStyle(PanelRow(round: shape.round))
  }
  /// More, a panel beside the bar from the logo, as on every viewer: the
  /// computer and its numbers on one line, the rows, the shortcuts. In the
  /// bar's units: its corner outside, rows `inset` in at the corner less that.
  private var moreMenu: some View {
    let rh = shape.row(), q = (rh * 0.2).rounded(), size = (rh * 0.46).rounded()
    func line() -> some View { Rectangle().fill(.white.opacity(0.12)).frame(height: 1).padding(.horizontal, shape.round).padding(.vertical, shape.inset / 2) }
    return VStack(alignment: .leading, spacing: 0) {
      // The computer, its numbers under it, as on every viewer: the whole line is the name's, the numbers are never cut.
      VStack(alignment: .leading, spacing: 2) {
        Text(link.hostName).font(.system(size: size, weight: .semibold)).lineLimit(1)
        Text(detail).font(.system(size: size - 2).monospacedDigit()).lineLimit(1).minimumScaleFactor(0.6)
          .foregroundStyle(health == 2 ? Color.mist.opacity(0.6) : health == 1 ? Color.orange : Color.coral)
      }.padding(.horizontal, shape.round).padding(.vertical, q / 2).frame(maxWidth: .infinity, minHeight: rh, alignment: .leading)
      line()
      ForEach(spare, id: \.self) { s in moreRow(face(s.rawValue).title, s.key) { open = false; act(s.rawValue) } }
      ForEach(rows(PanelItem.mac(screens: link.screens.count, toMac: link.remoteMac)), id: \.self) { item in macRow(item, rh: rh, q: q) }
      line()
      HStack(spacing: 14) {
        ForEach(PanelItem.footer.filter { $0.0 != "D" || link.dictation.ready }, id: \.0) { k, l in // English
          let there = k == "T" ? link.audio.micReady : true
          HStack(spacing: 6) { KeyCap(k, height: rh - 2 * q, round: shape.round - q); Text(l).lineLimit(1).minimumScaleFactor(0.6) }.opacity(there ? 1 : 0.5)
        }
      }.font(.system(size: size - 2)).foregroundStyle(Color.mist.opacity(0.6)).padding(.horizontal, shape.round).frame(height: rh)
    }
    .font(.system(size: size)).padding(shape.inset).frame(width: (shape.d * 7.4).rounded())
    .modifier(BarGlass(shape: RoundedRectangle(cornerRadius: shape.outer)))
    .environment(\.colorScheme, .dark)
  }
  @ViewBuilder private func macRow(_ item: PanelItem, rh: CGFloat, q: CGFloat) -> some View {
    switch item {
    case .fullScreen:
      moreRow(link.fills ? item.then ?? item.title : item.title, item.key) {
        open = false
        link.surface?.window?.turnFullScreen()
      }
    case .fullScreenStyle:
      HStack {
        Text(item.title); Spacer()
        Menu {
          ForEach(FullScreenStyle.allCases, id: \.self) { style in
            Toggle(isOn: Binding(get: { style == link.fullScreenStyle }, set: { _ in link.setFullScreenStyle(style) })) {
              Text(style.name)
              Text(style.line)
            }
          }
        } label: { panelValue(link.fullScreenStyle.short) }
          .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
      }.padding(.horizontal, shape.round).frame(height: rh)
    case .lockMouse:
      moreRow(link.surface?.locks == true ? item.then ?? item.title : item.title, item.key) {
        open = false
        link.surface?.lockToggle()
      }
    case .commandCtrl:
      moreRow(link.commandCtrl ? item.then ?? item.title : item.title, item.key) {
        open = false
        link.setCommandCtrl(!link.commandCtrl)
      }
    case .bandwidth:
      HStack {
        Text(item.title); Spacer()
        Menu {
          limits(item.title).pickerStyle(.inline)
        } label: { panelValue(Bandwidth.label(link.limit)) }
          .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
      }.padding(.horizontal, shape.round).frame(height: rh)
    case .screen:
      HStack {
        Text(item.title); Spacer()
        Menu { screenMenu } label: { panelValue(screenName) }
          .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
      }.padding(.horizontal, shape.round).frame(height: rh)
    case .editBar:
      moreRow(item.title, "") { editing = true; open = false }
    case .microphone:
      MicRow(audio: link.audio, host: link.hostName, mac: true, height: rh, round: shape.round)
    case .sound:
      HStack {
        Text(item.title); Spacer()
        Toggle(item.title, isOn: Binding(get: { link.audio.listen }, set: { link.setSoundHere($0) }))
          .toggleStyle(.switch).controlSize(.mini).labelsHidden().tint(.teal)
      }.padding(.horizontal, shape.round).frame(height: rh)
    case .sendKey:
      HStack {
        Text(item.title)
        Spacer()
        Menu {
          Button(T("Escape")) { link.key(53, special: true) }
          Button(link.remoteWindows ? T("Windows key") : T("Command key")) { link.key(55, special: true) }
          Divider()
          ForEach(0..<12) { i in
            Button("F\(i + 1)") {
              let keys: [UInt16] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
              link.key(keys[i], special: true)
            }
          }
        } label: { panelValue(T("Choose")) }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().disabled(!link.controlling)
      }.padding(.horizontal, shape.round).frame(height: rh)
    case .end:
      // End in coral, as on every viewer.
      moreRow(item.title, item.key) { open = false; link.disconnect() }.foregroundStyle(Color.coral)
    default:
      EmptyView()
    }
  }
  /// The shared shape (BarShape, from clients/icons/icons.json), sized from
  /// the window's short side.
  private var shape: BarShape { .desktop(screen.size) }
  /// The menu and More on the Mac: the mouse, or the keys (MacInput), choose.
  @ViewBuilder private var macMenu: some View {
    if menu.shown || open {
      Color.clear.contentShape(Rectangle())
        .onContinuousHover { if case .active(let p) = $0 { menu.point(CGPoint(x: p.x, y: p.y)) } }
        .gesture(SpatialTapGesture().onEnded { tap in
          if menu.shown { _ = menu.up(tap.location) } else { closeAll() }
        })
        .accessibilityHidden(true)
    }
    RingView(menu: menu, screen: screen.size, health: health, audio: link.audio, face: face)
    if open {
      // More where the ring was, whole on the screen.
      moreMenu.fixedSize()
        .onGeometryChange(for: CGSize.self) { $0.size } action: { moreHigh = $0.height }
        .position(x: min(max(menu.ring.middle.x, screen.minX + shape.d * 3.7 + 12), screen.maxX - shape.d * 3.7 - 12),
                  y: min(max(menu.ring.middle.y, top + moreHigh / 2 + 12), max(top + moreHigh / 2 + 12, screen.maxY - moreHigh / 2 - 12)))
        .transition(.opacity.combined(with: .scale(scale: 0.96)))
    }
  }
  /// ⌘ twice: the ring at the pointer, or in the middle when that is elsewhere.
  private func toggleMenu() {
    if menu.shown || open { return closeAll() }
    var at = CGPoint(x: screen.midX, y: screen.midY)
    if let s = link.surface, !s.locks, let w = s.window {
      let p = s.convert(w.mouseLocationOutsideOfEventStream, from: nil)
      if s.bounds.contains(p) { at = CGPoint(x: p.x, y: s.isFlipped ? p.y : s.bounds.height - p.y) }
    }
    if link.strip > 0 { at.y = max(at.y, top + shape.d * 3.75) }
    withAnimation(.easeOut(duration: 0.12)) { menu.open(at: at, in: screen.size, scale: shape.d / 40) }
    UserDefaults.standard.set(true, forKey: "hint.controls")
    if toast == T("Press ⌘ twice for the menu") { toast = nil }
    #if UI_TEST
    let asked = ProcessInfo.processInfo.environment
    if asked["LAMINAR_UI_MORE"] != nil { act(OwnBar.stays); menu.close() }
    if let k = asked["LAMINAR_UI_LIT"].flatMap({ Int32($0) }) { menu.turn(1); for _ in 0..<k { menu.turn(1) } }
    #endif
  }
  #endif
  #if os(iOS)
  /// More, a panel where the ring was: the link, then the choices as rows,
  /// End last in coral. In the bar's units (BarShape): its corner outside,
  /// rows `inset` in and rounded at the corner less that.
  private var moreRoom: (top: CGFloat, bottom: CGFloat) { (screen.minY + 4, area.maxY - 4) }
  /// The rows' height: 44 pt where they fit, less in a short picture (the
  /// Duo's open screen), never under 34.
  private var moreRow: CGFloat {
    let sh = shape, room = moreRoom
    let count = CGFloat(phoneRows.count + spare.count)
    let fixed = sh.row() + 1 + sh.inset + 2 * sh.inset + 12
    return min(44, max(34, ((room.bottom - room.top - fixed) / max(1, count)).rounded(.down)))
  }
  private var phoneRows: [PanelItem] {
    rows(PanelItem.phone(keys: !link.halfOpen, zoomed: link.zoomed, here: link.phoneSession && link.controlling, screens: link.screens.count, copies: link.takesCopies, newer: newer, command: Self.keys && !link.remoteMac))
  }
  /// A keyboard is attached. A simulator never says so.
  private static var keys: Bool {
    #if FIXTURE
    if CommandLine.arguments.contains("--ui-keys") { return true }
    #endif
    return GCKeyboard.coalesced != nil
  }
  /// Where not all rows fit (iPhone sideways), End stays in sight under the others.
  private var moreScroll: some View {
    VStack(spacing: 0) {
      ScrollView { morePanel(end: false) }.scrollIndicators(.visible).scrollIndicatorsFlash(onAppear: true)
      if phoneRows.contains(.end) {
        Rectangle().fill(Color.white.opacity(0.12)).frame(height: 1).padding(.horizontal, shape.round + shape.inset)
        phoneRow(.end).font(.copy).buttonStyle(.plain).padding([.horizontal, .bottom], shape.inset)
      }
    }
  }
  private func morePanel(end: Bool) -> some View {
    VStack(alignment: .leading, spacing: 0) {
      // The computer, its numbers under it, as on every viewer; a tap shows the statistics. The gestures are a small
      // help button beside them, not a row.
      HStack(spacing: 0) {
        Button { stats = true } label: {
          VStack(alignment: .leading, spacing: 2) {
            Text(link.hostName).font(.system(size: 15, weight: .semibold)).foregroundStyle(Color.mist).lineLimit(1)
            Text(PanelItem.detail(rtt: link.stats.rtt, fps: link.stats.fps, mbps: link.stats.kbps / 1000))
              .font(.note.monospacedDigit()).foregroundStyle(Color.mist.opacity(0.6)).lineLimit(1).fixedSize()
          }.padding(.leading, shape.round).padding(.vertical, 6)
            .frame(maxWidth: .infinity, minHeight: shape.row(), alignment: .leading).contentShape(Rectangle())
        }.accessibilityLabel(T("Connection details"))
        Button { hints = true; open = false } label: {
          Image(systemName: "questionmark.circle").font(.system(size: 17)).foregroundStyle(Color.mist.opacity(0.6))
            .frame(width: 44, height: 44).contentShape(Rectangle())
        }.accessibilityLabel(T("Gestures")).padding(.trailing, shape.round - 12)
      }
      Rectangle().fill(Color.white.opacity(0.12)).frame(height: 1).padding(.horizontal, shape.round).padding(.vertical, shape.inset / 2)
      ForEach(spare, id: \.self) { s in Button { open = false; act(s.rawValue) } label: { panelRow(face(s.rawValue).title) } }
      ForEach(phoneRows.filter { end || $0 != .end }, id: \.self) { item in phoneRow(item) }
      #if os(iOS)
      // A hardware keyboard: its letters at the panel's foot, as on the Mac,
      // never a pill over the rows.
      if GCKeyboard.coalesced != nil {
        let sh = shape
        Rectangle().fill(Color.white.opacity(0.12)).frame(height: 1).padding(.horizontal, sh.round).padding(.vertical, sh.inset / 2)
        HStack(spacing: 12) {
          ForEach(PanelItem.footer.filter { $0.0 != "D" || link.dictation.ready }, id: \.0) { k, l in // English
            let there = k == "T" ? link.audio.micReady : true
            HStack(spacing: 5) { KeyCap(k, height: 20, round: 6); Text(l).lineLimit(1).minimumScaleFactor(0.6) }.opacity(there ? 1 : 0.5)
          }
        }.font(.note).foregroundStyle(Color.mist.opacity(0.6)).padding(.horizontal, sh.round).frame(minHeight: 30)
      }
      #endif
    }
    .font(.copy).buttonStyle(.plain).padding(shape.inset)
  }
  @ViewBuilder private func phoneRow(_ item: PanelItem) -> some View {
    switch item {
    case .keyboard:
      Button { keyboardButton(); open = false } label: { panelRow(keyboard ? item.then ?? item.title : item.title) }
    case .keys:
      Button { expanded.toggle(); open = false } label: { panelRow(row ? item.then ?? item.title : item.title) }.disabled(keyboard)
    case .fit:
      Button { link.surface?.touchInput.cancel(); link.surface?.toggleFit(); open = false } label: { panelRow(item.title) }
    case .commandCtrl:
      Button { link.setCommandCtrl(!link.commandCtrl); open = false } label: { panelRow(link.commandCtrl ? item.then ?? item.title : item.title) }
    case .bringHere:
      Button {
        var action = Action()
        action.kind = 10
        link.send(action)
        open = false
      } label: { panelRow(item.title) }
    case .bandwidth:
      Menu { limits(item.title) } label: { panelRow(item.title, Bandwidth.label(link.limit)) }
    case .screen:
      Menu { screenMenu } label: { panelRow(item.title, screenName) }
        .menuOrder(.fixed)  // also when it opens upwards
    case .paste:
      // The system's button: it alone gets what was copied without a question.
      PasteButton(supportedContentTypes: [.plainText, .image]) { link.paste($0); open = false }
        .labelStyle(.titleAndIcon).buttonBorderShape(.capsule).tint(Color.white.opacity(0.16))
        .padding(.horizontal, shape.round).frame(height: moreRow)
    case .sendFiles:
      Menu {
        Button(T("Photos")) { sendTo = link.selected?.id; picking = true; open = false }
        Button(T("Files")) { sendTo = link.selected?.id; choosing = true; open = false }
      } label: { panelRow(item.title) }
        .menuOrder(.fixed)
    case .editBar:
      Button { editing = true; open = false } label: { panelRow(item.title) }
    case .sound:
      Toggle(isOn: Binding(get: { link.audio.listen }, set: { link.setSoundHere($0) })) { Text(item.title) }
        .tint(.teal).padding(.horizontal, shape.round).frame(height: moreRow)
    case .microphone:
      MicRow(audio: link.audio, host: link.hostName, mac: false, height: moreRow, round: shape.round)
    case .end:
      // At once: nobody gets here by accident.
      Button { open = false; link.disconnect(); keyboard = false } label: { panelRow(item.title, ink: .coral) }
    default:
      EmptyView()
    }
  }
  private func panelRow(_ title: String, _ value: String = "", ink: Color = .mist) -> some View {
    HStack {
      Text(title).foregroundStyle(ink)
      Spacer(minLength: 12)
      if !value.isEmpty {
        HStack(spacing: 3) {
          Text(value)
          Image(systemName: "chevron.right").font(.system(size: 11, weight: .semibold))
        }.foregroundStyle(Color.mist.opacity(0.6))
      }
    }.padding(.horizontal, shape.round).frame(height: moreRow)
    .contentShape(RoundedRectangle(cornerRadius: shape.round))
  }
  // A hardware keyboard opens command mode with two taps of Command.
  private func watchKeyboard() {
    GCKeyboard.coalesced?.keyboardInput?.keyChangedHandler = { [link] _, _, key, pressed in
      if key == .leftGUI || key == .rightGUI {
        if link.controlTap.control(pressed: pressed, at: CACurrentMediaTime()) {
          DispatchQueue.main.async { link.toggleControls.send() }
        }
      } else if pressed {
        link.controlTap.other()
      }
    }
  }
  // The keyboard is for typing to the host: close the controls with it, or
  // every letter would still count as a command-mode letter.
  private func keyboardButton() {
    keyboard.toggle()
    if keyboard { closeAll() }
  }
  // Hidden buttons give a hardware keyboard the command-mode keys.
  @ViewBuilder private var iosKeys: some View {
      Color.clear.onReceive(link.toggleControls) {
        if menu.shown || open { return closeAll() }
        // From a keyboard: all round, in the middle, for the arrow keys.
        withAnimation(.easeOut(duration: 0.12)) { menu.open(at: CGPoint(x: screen.midX, y: screen.midY), in: window ?? screen.size, scale: 1) }
      }
        .onAppear { watchKeyboard() }
        .onReceive(NotificationCenter.default.publisher(for: .GCKeyboardDidConnect)) { _ in watchKeyboard() }
        .onChange(of: open || menu.shown) { link.controlsOpen = open || menu.shown }
        .onDisappear { link.controlsOpen = false; menu.close() }
      // With a hardware keyboard, the same letters act while the menu is open.
      if menu.waiting {
        Button(T("Next")) { menu.arrow(1, 0) }.keyboardShortcut(.rightArrow, modifiers: []).hidden()
        Button(T("Next")) { menu.arrow(0, 1) }.keyboardShortcut(.downArrow, modifiers: []).hidden()
        Button(T("Back")) { menu.arrow(-1, 0) }.keyboardShortcut(.leftArrow, modifiers: []).hidden()
        Button(T("Back")) { menu.arrow(0, -1) }.keyboardShortcut(.upArrow, modifiers: []).hidden()
        Button(T("Choose")) { menu.choose() }.keyboardShortcut(.return, modifiers: []).hidden()
      }
      if open || menu.waiting {
        Button(T("Dictate")) { link.dictate(); closeAll() }
          .disabled(!link.dictation.ready).keyboardShortcut("d", modifiers: []).hidden()
        Button(T("End")) { closeAll(); link.disconnect() }.keyboardShortcut("q", modifiers: []).hidden()
        Button(T("Back")) { closeAll() }.keyboardShortcut(.escape, modifiers: []).hidden()
      }
  }
  #endif
  /// Where the ring may lie and what it does, whenever either changes.
  private func ready() {
    #if os(iOS)
    menu.width = window?.width ?? screen.maxX
    menu.room = screen.minY...max(screen.minY + 1, area.maxY)
    #endif
    menu.act = act
    menu.own = own
    menu.without = link.dictation.ready ? [] : [RingSpot.dictate.rawValue]
    menu.told = { lesson.told($0) }
    #if FIXTURE && targetEnvironment(simulator)
    // --ui-ring left|right[:LIT]: the menu waiting, or a spot of it lit under a thumb.
    if let how = argument("--ui-ring")?.split(separator: ":"), !menu.shown {
      let left = how[0] == "left"
      let y = window.map { $0.height * 0.55 } ?? 300
      let x = { (v: CGFloat) in left ? v : menu.width - v }
      if how.count == 1 { menu.open(left: left, y: y) } else if let k = Int(how[1]), menu.down(CGPoint(x: x(4), y: y)) {
        for i in 1...17 { _ = menu.moved(CGPoint(x: x(4 + CGFloat(i) * 4.2), y: y)) }
        let m = menu.ring.middle, p = menu.ring.icon(k)
        for i in 1...10 { _ = menu.moved(CGPoint(x: m.x + p.x * CGFloat(i) / 10, y: m.y + p.y * CGFloat(i) / 10)) }
      }
    }
    #endif
  }
  #if os(iOS)
  /// With the bar gone, what it showed at a glance: a line at each edge where
  /// the menu comes from, amber or coral while the link is slow or lost, and
  /// a coral dot while the computer listens to the microphone.
  private var edgeSigns: some View {
    ForEach([true, false], id: \.self) { left in
      ZStack(alignment: .top) {
        if health < 2 { Capsule().fill(health == 1 ? Color.orange : Color.coral).frame(width: 4, height: 44) }
        if link.audio.live && !left { MicDot(audio: link.audio).offset(y: -14) }
      }
      .frame(width: 12, height: 44)
      .position(x: left ? 8 : (window?.width ?? screen.maxX) - 8, y: screen.midY)
    }.allowsHitTesting(false).transition(.opacity)
  }
  #endif
  var body: some View {
    ZStack {
      if link.reconnecting != nil && !link.lost {
        Color.black.opacity(0.45).allowsHitTesting(false)
          .frame(width: screen.width, height: screen.height).position(x: screen.midX, y: screen.midY)
        TimelineView(.periodic(from: .now, by: 1)) { _ in
          let n = Int(Date().timeIntervalSince(link.reconnecting ?? Date()))
          HStack(spacing: 10) {
            if link.retryAsking {
              FlowFrame(state: .reconnecting, height: 16, time: nil)
              Text(link.permissionNotice(.retrying))
            } else {
              FlowMark(state: .reconnecting, height: 16)
              Text(T("Reconnecting to \(link.hostName)…"))
              if n >= 3 { Text(T("\(n) s")).monospacedDigit().foregroundStyle(.secondary) }
            }
          }.padding(.horizontal, 18).padding(.vertical, 11)
            #if os(macOS)
            .modifier(BarGlass(shape: Capsule()))
            #else
            .glassEffect(.regular, in: Capsule())
            #endif
            .environment(\.colorScheme, .dark)
        }.position(x: screen.midX, y: screen.midY)
      }
      #if os(iOS)
      if row {
        ModifierRow(link: link).frame(width: min(screen.width - 12, 860))
          .position(x: screen.midX, y: screen.maxY - 30)
      }
      if link.audio.live || health < 2 { edgeSigns }
      if menu.waiting || open {
        // Everywhere outside closes; a finger may also slide to a spot.
        Color.clear.contentShape(Rectangle()).ignoresSafeArea()
          .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .global)
            .onChanged { if menu.waiting { _ = menu.moved($0.location) } }
            .onEnded { if menu.waiting { _ = menu.up($0.location) } else if open { closeAll() } })
          .accessibilityHidden(true)
          .transition(.identity)  // Gone at once, so the next pull counts.
      }
      if let size = window { RingView(menu: menu, screen: size, health: health, audio: link.audio, face: face) }
      if open {
        let room = moreRoom, high = room.bottom - room.top, width = min(280, screen.width - 16)
        ViewThatFits(in: .vertical) {
          morePanel(end: true)
          // The bar shows that more rows lie below (iPhone sideways).
          moreScroll
        }
          .frame(width: width)
          .glassEffect(.regular, in: RoundedRectangle(cornerRadius: shape.outer))
          .modifier(Drawn(name: "more"))
          .environment(\.colorScheme, .dark)
          .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { moreHigh = $0 }
          .frame(maxHeight: high)
          // At the ring's side, its middle where the ring's was.
          .position(x: menu.ring.whole ? screen.midX : menu.ring.left ? screen.minX + 8 + width / 2 : screen.maxX - 8 - width / 2,
                    y: min(max(menu.ring.middle.y > 0 ? menu.ring.middle.y : screen.midY, room.top + moreHigh / 2), max(room.top + moreHigh / 2, room.bottom - moreHigh / 2)))
          .transition(.opacity.combined(with: .scale(scale: 0.96, anchor: menu.ring.whole ? .center : menu.ring.left ? .leading : .trailing)))
      }
      // The menu for those who can't pull: VoiceOver, Switch Control, Voice Control.
      Color.clear.frame(width: 44, height: 44).accessibilityElement().accessibilityLabel(T("Quick menu"))
        .accessibilityAddTraits(.isButton).accessibilityAction { open = true }
        .accessibilityActions { ForEach(own.shown.filter { !menu.without.contains($0) }, id: \.self) { id in Button(id == OwnBar.stays ? T("Laminar") : face(id).title) { act(id) } } }
        .allowsHitTesting(false).position(x: screen.maxX - 22, y: screen.midY)
      if lesson.step > 0 && !hints && !open && link.reconnecting == nil && !link.lost {
        if lesson.step != 4 && !lesson.out { PullSigns(screen: screen) }
        LessonCard(lesson: lesson).position(x: screen.midX, y: screen.minY + 66)
      }
      #else
      if !open && !menu.shown && link.audio.live {
        // A live mic, menu closed: one small coral dot; a click opens the menu.
        Button { toggleMenu() } label: {
          Circle().fill(Color.coral).frame(width: 10, height: 10)
            .overlay { Circle().stroke(Color.overlayStrong, lineWidth: 1) }
            .frame(width: 24, height: 24).contentShape(Circle())
        }.buttonStyle(.plain).help(T("Microphone on")).accessibilityLabel(T("Microphone on"))
          .position(x: screen.maxX - 28, y: screen.minY + 28)
      }
      macMenu
      #endif
      #if os(iOS)
      if hints {
        Color.black.opacity(0.4).contentShape(Rectangle()).onTapGesture { hints = false }
        GestureHints(direct: link.direct) { hints = false }
          .frame(width: min(390, screen.width - 24), height: min(442, screen.height - 24))
          .position(x: screen.midX, y: screen.midY)
      }
      #if FIXTURE && targetEnvironment(simulator)
      // --ui-menu bandwidth|screen: a system menu opens only at a touch, so
      // for a picture what is in it shows as a list.
      if let menu = argument("--ui-menu") {
        List {
          if menu == "screen" { screenMenu } else { limits("Bandwidth").pickerStyle(.inline).labelsHidden() }
        }.frame(width: min(330, screen.width - 24), height: min(520, screen.height - 24)).clipShape(RoundedRectangle(cornerRadius: 24))
          .environment(\.colorScheme, .dark).position(x: screen.midX, y: screen.midY)
      }
      #endif
      #endif
      if !open {
        DictationCaption(dictation: link.dictation, width: min(460, screen.width - 150))
          .position(x: screen.midX, y: screen.maxY - 36 - keyRow)
      }
      if !link.copying.isEmpty && link.reconnecting == nil {
        HStack(spacing: 10) {
          Text(link.copying).monospacedDigit().lineLimit(3)
          Button { link.stopCopying() } label: { Image(systemName: "xmark.circle.fill").imageScale(.large) }
            .buttonStyle(.plain).help(T("Stop copying")).accessibilityLabel(T("Stop copying"))
        }
        .font(.callout.weight(.medium)).padding(.horizontal, 16).padding(.vertical, 9)
        .glassEffect(.regular, in: Capsule()).environment(\.colorScheme, .dark)
        .accessibilityElement(children: .contain)
        // At the top while the bar is open, else above what else is said at the bottom.
        // More lines grow away from the edge.
        .frame(width: screen.width - 32, height: 100, alignment: open ? .top : .bottom)
        .position(x: screen.midX, y: open ? top + 66
          : screen.maxY - 66 - keyRow - (dictating ? 48 : 0) - (toast == nil ? 0 : 48))
      }
      #if os(iOS)
      if let files = link.offered, link.copying.isEmpty && link.reconnecting == nil {
        HStack(spacing: 12) {
          Text(files.text).lineLimit(1).truncationMode(.middle).minimumScaleFactor(0.8)
          Button(T("Save")) { link.saveFiles() }.fontWeight(.semibold)
          Button { link.offered = nil } label: { Image(systemName: "xmark.circle.fill").imageScale(.large) }
            .buttonStyle(.plain).accessibilityLabel(T("Dismiss"))
        }
        .font(.callout.weight(.medium)).padding(.horizontal, 16).padding(.vertical, 9)
        .glassEffect(.regular, in: Capsule()).environment(\.colorScheme, .dark)
        .accessibilityElement(children: .contain)
        .frame(maxWidth: screen.width - 32)
        .position(x: screen.midX, y: open ? top + 36
          : screen.maxY - 36 - keyRow - (dictating ? 48 : 0) - (toast == nil ? 0 : 48))
      }
      #endif
      #if !os(tvOS)
      if link.reconnecting == nil && !link.lost && !keyboardUp {
        LockedSays(link: link, locked: link.lockedScreens)
          .frame(maxWidth: min(520, screen.width - 24))
          .frame(width: screen.width, height: max(1, sayRoom.bottom - sayRoom.top), alignment: open ? .top : .bottom)
          .position(x: screen.midX, y: (sayRoom.top + sayRoom.bottom) / 2)
      }
      #endif
      if let app = link.administrator {
        // Keep the entire warning, even if a translation puts the name first.
        let marker = "\u{fffc}"
        let words = T("Administrator control: \(marker)").components(separatedBy: marker)
        let line = words.joined(separator: app)
        HStack(spacing: 0) {
          Text(words[0]).layoutPriority(1)
          Text(app).lineLimit(1).truncationMode(.tail)
          if words.count > 1 { Text(words[1]).layoutPriority(1) }
        }.font(.callout.weight(.medium))
          .padding(.horizontal, 16).padding(.vertical, 9)
          #if os(macOS)
          .modifier(BarGlass(shape: Capsule()))
          #else
          .glassEffect(.regular.tint(.black.opacity(0.6)), in: Capsule())
          #endif
          .environment(\.colorScheme, .dark)
          .accessibilityElement(children: .ignore).accessibilityLabel(line)
          .onChange(of: line, initial: true) { AccessibilityNotification.Announcement(line).post() }
          .frame(maxWidth: max(1, screen.width - (link.audio.live ? 88 : 32)))
          .position(x: screen.midX, y: top + 32).allowsHitTesting(false)
      }
      if let toast {
        Text(toast).font(.callout.weight(.medium)).multilineTextAlignment(.center)
          .padding(.horizontal, 18).padding(.vertical, 10)
          .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 22)).environment(\.colorScheme, .dark)
          .frame(maxWidth: screen.width - 32)
          .position(x: screen.midX, y: screen.maxY - (dictating ? 84 + keyRow : 32)).allowsHitTesting(false)
          .task(id: toast) {
            #if FIXTURE && targetEnvironment(simulator)
            if argument("--ui-toast") != nil { return }  // It stays for its picture.
            #endif
            try? await Task.sleep(for: .seconds(toast == T("Press ⌘ twice for the menu") ? 12 : 2.5))
            if !Task.isCancelled { self.toast = nil }
          }
      }
    }.foregroundStyle(Color.mist)
      #if os(macOS)
      .buttonStyle(.plain)
      .onReceive(link.toggleControls) { toggleMenu() }
      .onChange(of: open || menu.shown) {
        link.controlsOpen = open || menu.shown
        if link.controlsOpen { link.surface?.cancelInput() }
      }
      .onDisappear { link.controlsOpen = false; menu.close() }
      #else
      .background { iosKeys }
      .onChange(of: open, initial: true) { if open { newer = live_newer() } }
      .onReceive(link.copyNotice) { toast = $0 }
      .fileImporter(isPresented: $choosing, allowedContentTypes: [.item], allowsMultipleSelection: true) {
        if case .success(let files) = $0, !files.isEmpty { link.send(files: files, to: sendTo) }
      }
      // Compatible: a Windows PC may not open an iPhone's HEIC.
      .photosPicker(isPresented: $picking, selection: $photos, matching: .images, preferredItemEncoding: .compatible)
      .onChange(of: photos) {
        if !photos.isEmpty { link.send(photos: photos, to: sendTo) }
        photos = []
      }
      #if FIXTURE && targetEnvironment(simulator)
      // emulate.sh typing: press the panel's keyboard button as a finger would.
      .onReceive(NotificationCenter.default.publisher(for: .init("TestKeyboardButton"))) { _ in keyboardButton() }
      #endif
      .sheet(isPresented: $settings) { SettingsView(link: link).presentationDetents([.medium, .large]) }
      #endif
      #if os(iOS)
      .onReceive(link.toggleKeyboard) { keyboardButton() }
      #endif
      .onReceive(link.dictation.notice) { toast = $0 }
      .sheet(isPresented: $editing) {
        #if os(iOS)
        EditBar(own, windows: link.remoteWindows, steps: { lesson.begin(again: true) })
        #else
        EditBar(own, windows: link.remoteWindows, room: screen.height - 32)
        #endif
      }
      .onChange(of: screen, initial: true) { ready() }
      .onChange(of: keyboard) { ready() }
      .onChange(of: ObjectIdentifier(own)) { ready() }
      .onReceive(link.dictation.$ready.removeDuplicates()) { _ in DispatchQueue.main.async { ready() } }
      .onChange(of: link.typeable) {
        if !link.typeable { link.dictation.stop(T("Dictation stopped: can’t type on \(link.hostName) right now")) }
      }
      .onReceive(link.audio.$error.removeDuplicates()) { if !$0.isEmpty { toast = $0 } }
      .task(id: link.lost) { if link.lost { await link.lookForSignIn() } }
      .onChange(of: link.lost) { if link.lost { stats = false; settings = false } }
      .onAppear {
        #if FIXTURE && targetEnvironment(simulator)
        if CommandLine.arguments.contains("--ui-open") {
          open = true
          // And again once the preview's session has settled.
          DispatchQueue.main.asyncAfter(deadline: .now() + 3) { open = true }
        }
        if CommandLine.arguments.contains("--ui-stats") { stats = true }
        if CommandLine.arguments.contains("--ui-hints") { hints = true }
        if let words = argument("--ui-toast") { toast = words }
        if CommandLine.arguments.contains("--ui-own") && own.shortcuts.isEmpty {
          own.add(Shortcut(name: "Speaker", keys: [227, 44], icon: "voice"))
          own.add(Shortcut(name: "Spotlight", keys: [227, 44], icon: "search"), show: false)
          own.add(Shortcut(name: "Screenshot", keys: [225, 227, 33], icon: "camera"), show: false)
        }
        if CommandLine.arguments.contains("--ui-edit") { editing = true }
        #endif
        ready()
        #if os(iOS)
        lesson.begin()
        #else
        // At each start, long enough to read, until the menu has been opened
        // once: it is also the way out (the same rule in every app).
        if !UserDefaults.standard.bool(forKey: "hint.controls") { toast = T("Press ⌘ twice for the menu") }
        #endif
      }
      .onReceive(link.lockedScreens.$open) { lockedOpen = $0 }
      .onReceive(NotificationCenter.default.publisher(for: Session.savedPairing).receive(on: RunLoop.main)) { _ in
        link.lockedScreens.pairingSaved(link.selected)
      }
      #if os(macOS)
      .alert(link.lostTitle, isPresented: Binding(get: { link.lost && !lockedOpen }, set: { _ in })) {
        Button(link.lostAction) { link.lostChosen() }.keyboardShortcut(.defaultAction)
        Button(T("Back to computers"), role: .cancel) { link.disconnect() }
      } message: {
        if !link.lockedScreens.says.isEmpty { Text(link.lockedScreens.says) }
        else if !link.lostNote.isEmpty { Text(link.lostNote) }
      }
      #else
      .sheet(isPresented: $stats) { StatsSheet(link: link).presentationDetents([.medium]) }
      .sheet(isPresented: Binding(get: { lockedOpen ? link.lockedScreens.fromLost : link.lost }, set: { _ in })) {
        LostSheet(link: link, locked: link.lockedScreens).lockedScreens(link, fromLost: true).presentationDetents([.medium]).interactiveDismissDisabled()
      }
      #endif
      #if FIXTURE && targetEnvironment(simulator)
        .task(id: link.controlling) {
          #if EMULATE
          if link.controlling && argument("--touch-script") == "win6" {
            hints = false
            try? await link.surface?.touchInput.replayWindows()
            return
          }
          #endif
          guard link.controlling, link.address == "127.0.0.1:49861",
            let script = argument("--touch-script"),
            ["direct", "pad", "half", "hold"].contains(script)
          else { return }
          link.posture(script == "half")
          link.direct = script == "direct"
          hints = true
          FileHandle.standardError.write(Data("hint ready\n".utf8))
          try? await Task.sleep(for: .seconds(3))
          guard !Task.isCancelled else { return }
          hints = false
          open = true
          if script == "hold" {
            await link.surface?.touchInput.replayHold()
          } else {
            link.surface?.touchInput.replay(script)
          }
        }
      #endif
      #if os(iOS)
      .onChange(of: hints) {
        if hints {
          keyboard = false
          link.surface?.touchInput.cancel()
        }
      }
      #endif
  }
}

struct StatsSheet: View {
  @Environment(\.dismiss) private var dismiss
  @ObservedObject var link: Link
  private func row(_ title: String, _ detail: String, _ value: String, _ verdict: Color?) -> some View {
    LabeledContent {
      HStack(spacing: 8) {
        Text(value).monospacedDigit().foregroundStyle(.primary)
        if let verdict { Circle().fill(verdict).frame(width: 8, height: 8) }
      }
    } label: {
      Text(title)
      Text(detail)
    }
  }
  var body: some View {
    let s = link.stats
    let latency: Color = s.rtt < 20 ? .green : s.rtt < 60 ? .yellow : .red
    let smooth: Color = s.loss < 0.5 ? .green : s.loss < 3 ? .yellow : .red
    let overall = [latency, smooth].contains(.red) ? T("Struggling")
      : [latency, smooth].allSatisfy { $0 == .green } ? T("Running smoothly") : T("Good")
    Form {
      Section {
        row(T("Delay"), T("Time to reach the computer and back"), T("\(decimals(s.rtt, 0)) ms"), latency)
        row(T("Smoothness"), T("Frames arriving on time"), T("\(decimals(s.fps, 0)) fps · \(decimals(s.loss, 1))% loss"), smooth)
        row(T("Data rate"), T("Data received per second"), T("\(decimals(s.kbps / 1000, 1)) Mb/s"), nil)
        if !s.path.isEmpty { LabeledContent(T("Route"), value: s.path) }
      } header: {
        HStack(spacing: 10) {
          FlowMark(state: link.linkState, height: 22)
          VStack(alignment: .leading, spacing: 1) {
            Text(T("Connection to \(link.hostName)")).font(.headline).foregroundStyle(.primary)
            Text(overall).font(.callout).foregroundStyle(.secondary)
          }
          #if os(iOS)
          Spacer(minLength: 8)
          // Sideways on a phone the sheet fills the screen: a way out.
          Button { dismiss() } label: {
            Image(systemName: "xmark").font(.system(size: 14, weight: .semibold))
              .frame(width: 30, height: 30).background(.white.opacity(0.12), in: Circle())
          }.buttonStyle(.plain).foregroundStyle(.primary).accessibilityLabel(T("Close"))
          #endif
        }.textCase(nil).padding(.bottom, 4)
      }
    }.formStyle(.grouped).scrollContentBackground(.hidden)
    #if os(macOS)
    .frame(width: 380).fixedSize(horizontal: false, vertical: true)
    #endif
  }
}

struct LostSheet: View {
  @ObservedObject var link: Link
  @ObservedObject var locked: LockedLink
  var body: some View {
    VStack(spacing: 10) {
      FlowMark(state: .lost, height: 36).padding(.bottom, 6)
      Text(link.lostTitle).font(.title2.weight(.semibold)).multilineTextAlignment(.center)
      if !locked.says.isEmpty {
        LockedNotice(text: locked.says, act: {}, dismiss: { locked.says = "" })
      } else if !link.lostNote.isEmpty {
        Text(link.lostNote)
          .foregroundStyle(.secondary).multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
      }
      #if os(macOS)
      HStack {
        Button(T("Back to computers")) { link.disconnect() }.keyboardShortcut(.cancelAction)
        Spacer()
        Button(link.lostAction) { link.lostChosen() }.keyboardShortcut(.defaultAction)
      }.padding(.top, 14)
      #else
      Button { link.lostChosen() } label: {
        Text(link.lostAction).frame(maxWidth: .infinity)
      }
        .buttonStyle(.borderedProminent).controlSize(.large).padding(.top, 12)
      Button(T("Back to computers")) { link.disconnect() }.controlSize(.large)
      #endif
    }.padding(24)
    #if os(macOS)
    .frame(width: 380)
    #else
    .frame(maxWidth: 420).frame(maxWidth: .infinity, maxHeight: .infinity)
    #endif
  }
}

/// The one switch for this device's session logs: timing rows, the flight
/// files and, through the session, the host's log of it.
#if UPDATES
struct UpdateRows: View {
  @ObservedObject private var updates = Updates.shared
  var body: some View {
    Toggle(T("Check for updates automatically"), isOn: Binding(get: { updates.automatic }, set: { updates.automatic = $0 }))
    if let next = updates.waiting { Text(T("Laminar \(next) will install when no session is open.")) }
    else { Button(T("Check for updates")) { updates.look() } }
  }
}
#endif
struct SettingsView: View {
  @ObservedObject var link: Link
  @Environment(\.dismiss) private var dismiss
  @AppStorage("deviceName") private var deviceName = ""
  #if os(macOS)
  @State private var width: CGFloat = 0
  #endif
  @FocusState private var nameFocused: Bool
  @State private var editingName = false
  #if os(macOS)
  private var ownName: String { Foundation.Host.current().localizedName ?? T("Mac") }
  #elseif os(iOS)
  private var ownName: String { UIDevice.current.name }
  #endif
  private var version: String {
    let info = Bundle.main.infoDictionary
    let version = info?["CFBundleShortVersionString"] as? String ?? "?"
    let build = info?["LaminarBuild"] as? String ?? info?["CFBundleVersion"] as? String ?? "1"
    return T("Laminar \(version) (build \(build))")
  }
  var body: some View {
    NavigationStack {
      Form {
        Section {
          Picker(T("Frame rate"), selection: Binding(get: { link.gameHz }, set: { link.selectRate($0) })) {
            Text(T("Automatic")).tag(0)
            Text(T("\(60) fps")).tag(60)
            Text(T("\(120) fps")).tag(120)
          }
        }
        #if os(iOS)
        Section(T("Input")) {
          Picker(T("Touch mode"), selection: Binding(get: { link.direct }, set: { if $0 != link.direct { link.switchMode() } })) {
            Text(T("Touch")).tag(true)
            Text(T("Pointer")).tag(false)
          }
        }
        #endif
        if link.active {
          Toggle(T("Sound"), isOn: Binding(get: { link.audio.listen }, set: { link.setSoundHere($0) }))
        }
        Section {
          LogsToggle()
        } footer: {
          Text(T("Keeps connection details, never images, sound, or what you type."))
        }
        #if !os(tvOS)
        Section {
          LabeledContent(T("This device’s name")) {
            #if os(macOS)
            // A field only once clicked: a stray key can't rename this Mac.
            if editingName {
              TextField(T("This device’s name"), text: $deviceName, prompt: Text(ownName)).multilineTextAlignment(.trailing)
                .labelsHidden().focused($nameFocused)
                .onSubmit { editingName = false }
                .onChange(of: nameFocused) { _, on in if !on { editingName = false } }
                .onAppear { nameFocused = true }
            } else {
              Button { editingName = true } label: {
                Text(deviceName.isEmpty ? ownName : deviceName).foregroundStyle(deviceName.isEmpty ? .secondary : .primary)
                  .frame(maxWidth: .infinity, alignment: .trailing).contentShape(Rectangle())
              }.buttonStyle(.plain).help(T("Rename"))
            }
            #else
            TextField(T("This device’s name"), text: $deviceName, prompt: Text(ownName)).multilineTextAlignment(.trailing)
              .focused($nameFocused)
            #endif
          }
        }
        #endif
        Section(T("About")) {
          Text(version)
          #if os(iOS)
          // `Link` alone is our session with a computer.
          SwiftUI.Link(T("Privacy policy"), destination: URL(string: "https://" + privacyPolicy)!)
          #endif
          #if UPDATES
          UpdateRows()
          #endif
        }
      }
      .navigationTitle(T("Settings"))
      #if os(iOS)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar { ToolbarItem(placement: .confirmationAction) { Button(T("Done")) { dismiss() } } }
      #else
      // A page of the window, under its sidebar's Settings row, with the
      // same edges as a computer's page.
      .formStyle(.grouped)
      .contentMargins(.horizontal, max(20, (width - 560) / 2), for: .scrollContent)
      .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
      .toolbar(removing: .title)
      // The name field doesn't take the keyboard by itself: a stray key would rename this Mac.

      #endif
    }
  }
}

#if os(iOS)
private struct GestureHints: View {
  let direct: Bool
  let close: () -> Void
  private func line(_ symbol: String, _ text: String) -> some View {
    HStack(spacing: 12) {
      Image(systemName: symbol).foregroundStyle(Color.live).frame(width: 24)
      Text(text).font(.subheadline).fixedSize(horizontal: false, vertical: true)
    }
  }
  var body: some View {
    VStack(spacing: 14) {
      HStack {
        Text(direct ? T("Touch") : T("Pointer")).font(.title2.bold())
        Spacer()
        Button(T("Done"), action: close).buttonStyle(.glassProminent)
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          if direct {
            line("hand.tap", T("Tap to click where you touch."))
            line("arrow.up.and.down", T("Swipe to scroll what’s under your finger. Touch to stop."))
            line("hand.draw", T("Touch and hold, then slide, to drag or select. A steady ring means the mouse button is down."))
            line("hand.point.up.left", T("Touch and hold, or tap with two fingers, to right-click."))
            line(
              "arrow.up.left.and.arrow.down.right",
              T("Pinch to zoom. Slide two fingers to move around the screen. Double-tap with two fingers to fit."))
          } else {
            line("hand.tap", T("Slide to move the pointer. Tap to click."))
            line("hand.draw", T("To drag, tap, then touch again and slide. Or touch and hold, then slide."))
            line("hand.point.up.left", T("To right-click, hold and release, or tap with two fingers."))
            line("arrow.up.and.down", T("Swipe two fingers to scroll. Touch to stop."))
            line(
              "arrow.up.left.and.arrow.down.right",
              T("Pinch to zoom; the view follows the pointer. Double-tap with two fingers to fit."))
          }
          line("switch.2", T("Slide in from either edge to open the quick menu, where you can also switch between Touch and Pointer."))
          line("keyboard", T("Tap with three fingers to show or hide the keyboard."))
          line("hand.raised", T("Touch and hold with three fingers to middle-click."))
          line(
            "command",
            T("Tap a modifier key once for the next key or click. Double-tap to lock it. Tap again to unlock."))
        }.frame(maxWidth: .infinity, alignment: .leading)
      }
    }.padding(20).glassEffect(.regular, in: RoundedRectangle(cornerRadius: 28))
    .environment(\.colorScheme, .dark)
  }
}
#endif

#if os(macOS) || os(iOS)
/// A key letter in a small rounded cap.
struct KeyCap: View {
  let key: String
  /// Its height, and its corner: the corner of what holds it less the space round it.
  var height: CGFloat = 16
  var round: CGFloat = 8
  init(_ key: String, height: CGFloat = 16, round: CGFloat = 8) { (self.key, self.height, self.round) = (key, height, round) }
  var body: some View {
    Text(key).font(.system(size: (height * 0.62).rounded(), weight: .semibold)).monospaced().lineLimit(1).fixedSize()
      .padding(.horizontal, height * 0.25)
      .frame(minWidth: height, minHeight: height, maxHeight: height)
      .background(.white.opacity(0.16), in: RoundedRectangle(cornerRadius: min(round, height / 2)))
  }
}
#endif

extension BarShape {
  /// Everything beside the bar has its corner; rows sit `inset` in, rounded
  /// at the corner less that; a row is the circle less the padding, at least
  /// `minRow` (44 pt to tap on a phone).
  var outer: CGFloat { thick / 2 }
  var inset: CGFloat { 2 * pad }
  var round: CGFloat { outer - inset }
  /// From the bar to a panel beside it.
  var apart: CGFloat { 2 * pad }
  func row(minRow: CGFloat = 0) -> CGFloat { max(minRow, d - 2 * pad) }
}

#if os(macOS)
/// The bar's glass. Off-screen pictures can't show Liquid Glass, so with
/// LAMINAR_FLAT_GLASS set they get a flat dark fill and rim of the same shape.
struct BarGlass<S: Shape>: ViewModifier {
  let shape: S
  var interactive = false
  func body(content: Content) -> some View {
    if ProcessInfo.processInfo.environment["LAMINAR_FLAT_GLASS"] != nil {
      content.background(shape.fill(Color(red: 0.14, green: 0.15, blue: 0.16).opacity(0.9)).overlay(shape.stroke(.white.opacity(0.17), lineWidth: 1)))
    } else {
      content.glassEffect(interactive ? .regular.interactive() : .regular, in: shape)
    }
  }
}
/// A row of More: a soft rounded fill on hover, firmer while pressed.
struct PanelRow: ButtonStyle {
  let round: CGFloat
  func makeBody(configuration: Configuration) -> some View { Face(configuration: configuration, round: round) }
  private struct Face: View {
    let configuration: ButtonStyleConfiguration
    let round: CGFloat
    @State private var hover = false
    var body: some View {
      configuration.label
        .background(RoundedRectangle(cornerRadius: round).fill(Color.white.opacity(configuration.isPressed ? 0.18 : hover ? 0.10 : 0)))
        .onHover { hover = $0 }
    }
  }
}
#endif

/// A coral dot on the Laminar icon while an app on the computer has this
/// device's microphone open: the one sign of it now the bar has no mic.
struct MicDot: View {
  @ObservedObject var audio: ClientAudio
  var body: some View {
    if audio.live {
      Circle().fill(Color.coral).frame(width: 7, height: 7)
        .overlay { Circle().stroke(Color.black.opacity(0.55), lineWidth: 1) }
        .accessibilityLabel(T("Microphone in use"))
    }
  }
}

/// More's microphone row: a switch, greyed where the computer has no
/// Laminar microphone; no line under it, as it explains itself. It
/// watches the audio itself, which the bar's own view doesn't.
struct MicRow: View {
  @ObservedObject var audio: ClientAudio
  let host: String
  let mac: Bool
  let height: CGFloat
  let round: CGFloat
  var body: some View {
    let on = Binding(get: { audio.mic }, set: { if $0 != audio.mic { audio.switchMic() } })
    HStack {
      Text(PanelItem.microphone.title); Spacer()
      if mac {
        Toggle(PanelItem.microphone.title, isOn: on)
          .toggleStyle(.switch).controlSize(.mini).labelsHidden().tint(.teal)
      } else {
        Toggle(PanelItem.microphone.title, isOn: on).labelsHidden().tint(.teal)
      }
    }
    .disabled(!audio.micReady && !audio.mic)
    .padding(.horizontal, round).frame(height: height)
  }
}
