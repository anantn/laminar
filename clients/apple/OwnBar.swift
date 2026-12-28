import SwiftUI
#if os(macOS)
import AppKit
#endif

/// A shortcut of the person's own on the bar: one icon, a name, and the keys
/// it presses together on the computer, as USB usages with the modifiers
/// first (Command Space is [227, 44]).
struct Shortcut: Codable, Hashable, Identifiable {
  var id = UUID().uuidString
  var name: String
  var keys: [UInt16]
  /// One of icons.json "shortcuts" "icons", drawn as BarIcon "sc.NAME".
  var icon: String = "command"

  static let modifiers: [(usage: UInt16, mac: String, pc: String)] = [
    (224, "⌃", T("Ctrl")), (226, "⌥", T("Alt")), (225, "⇧", T("Shift")), (227, "⌘", T("Win")),
  ]
  /// Keys a shortcut can end in, with their names.
  static let keys: [(UInt16, String)] = {
    var k: [(UInt16, String)] = [(44, T("Space")), (40, T("Return")), (41, T("Esc")), (43, T("Tab")), (42, T("Delete"))]
    for (i, c) in "ABCDEFGHIJKLMNOPQRSTUVWXYZ".enumerated() { k.append((UInt16(4 + i), String(c))) }
    for (i, c) in "1234567890".enumerated() { k.append((UInt16(30 + i), String(c))) }
    for i in 0..<12 { k.append((UInt16(58 + i), "F\(i + 1)")) }
    k += [(80, "←"), (79, "→"), (82, "↑"), (81, "↓")]
    return k
  }()
  /// Its name, or its keys when it has none.
  func title(pc: Bool = false) -> String {
    name.trimmingCharacters(in: .whitespaces).isEmpty ? Shortcut.spell(keys, pc: pc) : name
  }
  static func isModifier(_ u: UInt16) -> Bool { (224...231).contains(u) }
  static func keyName(_ u: UInt16) -> String { keys.first { $0.0 == u }?.1 ?? "?" }
  /// The key as a key cap writes it, short enough for the bar.
  static func capName(_ u: UInt16) -> String {
    [44: "␣", 40: "↩", 43: "⇥", 42: "⌫"][u] ?? keyName(u)
  }
  /// The keys as words: "⌘ Space" for a Mac, "Win+Space" for a PC.
  static func spell(_ keys: [UInt16], pc: Bool = false) -> String {
    let mods = keys.filter(isModifier).compactMap { u in modifiers.first { $0.usage == u } }
    let rest = keys.filter { !isModifier($0) }.map(keyName)
    if pc { return (mods.map(\.pc) + rest).joined(separator: "+") }
    return mods.map(\.mac).joined() + (rest.isEmpty ? "" : (mods.isEmpty ? "" : " ") + rest.joined(separator: " "))
  }
  /// The usual order: Control, Option, Shift, Command, then the key.
  static func ordered(_ mods: Set<UInt16>, _ key: UInt16?) -> [UInt16] {
    modifiers.map(\.usage).filter(mods.contains) + (key.map { [$0] } ?? [])
  }
  /// The icon icons.json lists for shortcuts, in its order.
  static let icons = ["command", "search", "sparkle", "voice", "terminal", "play", "camera", "lock",
                      "grid", "window", "moon", "bolt", "star", "undo", "copy", "key"]
}

/// The quick menu as the person arranged it on this device for one computer:
/// its spots in order (RingSpot, icons.json "ring", and their own shortcuts),
/// shown or waiting in the tray. Laminar, which opens More, always stays.
final class OwnBar: ObservableObject {
  /// The spots this viewer has, and those it starts with, in order.
  #if os(iOS)
  static let device = "iphone", first = RingSpot.touch.map(\.rawValue), most = RingSpot.most.pulled
  #elseif os(tvOS)
  static let device = "tv", first = RingSpot.tv.map(\.rawValue), most = RingSpot.most.whole
  #else
  static let device = "mac", first = RingSpot.desktop.map(\.rawValue), most = RingSpot.most.whole
  #endif
  static let stays = RingSpot.laminar.rawValue
  static func title(_ id: String) -> String { RingSpot(rawValue: id)?.title ?? id }
  static func icon(_ id: String) -> String { RingSpot(rawValue: id)?.icon ?? "sc.command" }
  /// Nobody searches the desktop or switches windows in Steam (launch.rs).
  private static let desktopOnly = ["windows", "search"]

  private struct Saved: Codable {
    var shown: [String]
    var shortcuts: [Shortcut]
  }
  /// What the bar shows, in order: built-in ids and shortcuts' ids.
  @Published var shown: [String] = []
  @Published var shortcuts: [Shortcut] = []
  /// The spots of this viewer that the computer has keys for.
  let builtIn: [String]
  private let first: [String]
  private let key: String

  /// The menu of a computer, the same one in every window.
  @MainActor static func of(_ computer: String, mac: Bool, windows: Bool, steam: Bool) -> OwnBar {
    let name = "\(computer)\(steam ? " steam" : "") \(mac) \(windows)"
    if let known = all[name] { return known }
    let new = OwnBar(computer, mac: mac, windows: windows, steam: steam)
    all[name] = new
    return new
  }
  @MainActor private static var all: [String: OwnBar] = [:]

  init(_ computer: String = "", mac: Bool = true, windows: Bool = false, steam: Bool = false) {
    builtIn = RingSpot.allCases.filter { $0.on.contains(OwnBar.device) }.map(\.rawValue).filter { id in
      var k = [UInt16](repeating: 0, count: 8)
      return !OwnBar.desktopOnly.contains(id) || id.withCString { live_ring_keys($0, mac, windows, &k, k.count) } > 0
    }
    let known = builtIn
    first = OwnBar.first.filter { known.contains($0) && !(steam && OwnBar.desktopOnly.contains($0)) }
    key = "ring.spots.\(computer)\(steam ? " steam" : "")"
    func read(_ key: String) -> Saved? {
      UserDefaults.standard.data(forKey: key).flatMap { try? JSONDecoder().decode(Saved.self, from: $0) }
    }
    // One menu for all, before each computer had its own: it was made for a Mac.
    let old = mac && !steam
    if let saved = read(key) ?? (old ? read("ring.spots") : nil) {
      shortcuts = saved.shortcuts
      shown = saved.shown.filter(Set(builtIn + saved.shortcuts.map(\.id)).contains)
      last()
    } else {
      shown = first
      // The shortcuts that stood on the bar before there was a ring.
      guard old, let bar = read("bar.shortcuts") else { return }
      shortcuts = bar.shortcuts
      for s in bar.shown where shortcut(s) != nil && !full { shown.insert(s, at: ownPlace) }
    }
  }
  #if !os(tvOS)
  /// A ring to arrange them on: as a thumb would have it, or all round.
  func example(_ scale: CGFloat) -> RingState {
    var r = live_ring_new(Float(scale))
    let n = shown.count
    #if os(iOS)
    live_ring_open_side(&r, true, 500, 1000, 0, 1000, n)
    #else
    live_ring_open(&r, 500, 500, 1000, 1000, n)
    #endif
    return r
  }
  #endif
  var full: Bool { shown.count >= OwnBar.most }
  /// Laminar stays the last, at the bottom of the ring.
  private func last() { shown = Array(shown.filter { $0 != OwnBar.stays }.prefix(OwnBar.most - 1)) + [OwnBar.stays] }
  /// Where a new shortcut goes: before Laminar.
  private var ownPlace: Int { shown.firstIndex(of: OwnBar.stays) ?? shown.count }
  /// Buttons and shortcuts not on the bar, ready to add.
  var tray: [String] { (builtIn + shortcuts.map(\.id)).filter { !shown.contains($0) } }
  func shortcut(_ id: String) -> Shortcut? { shortcuts.first { $0.id == id } }
  func save() {
    UserDefaults.standard.set(try? JSONEncoder().encode(Saved(shown: shown, shortcuts: shortcuts)), forKey: key)
  }
  func add(_ s: Shortcut, show: Bool = true) {
    shortcuts.append(s)
    if show && !full { shown.insert(s.id, at: ownPlace) }
    save()
  }
  func update(_ s: Shortcut) {
    guard let i = shortcuts.firstIndex(where: { $0.id == s.id }) else { return }
    shortcuts[i] = s
    save()
  }
  func remove(_ id: String) {
    shortcuts.removeAll { $0.id == id }
    shown.removeAll { $0 == id }
    save()
  }
  /// Puts a button on the bar before `before` (at the end when nil), or
  /// moves it there when it is already on it.
  func place(_ id: String, before: String?) {
    guard id != before, shown.contains(id) || !full else { return }
    shown.removeAll { $0 == id }
    if let before, let i = shown.firstIndex(of: before) { shown.insert(id, at: i) } else { shown.append(id) }
    last()
    save()
  }
  /// Moves a button on the bar by one place (keyboard and controller).
  func nudge(_ id: String, by: Int) {
    guard let i = shown.firstIndex(of: id) else { return }
    let j = min(max(i + by, 0), shown.count - 1)
    shown.move(fromOffsets: [i], toOffset: j > i ? j + 1 : j)
    last()
    save()
  }
  func takeOff(_ id: String) {
    guard id != OwnBar.stays else { return }
    shown.removeAll { $0 == id }
    save()
  }
  func reset() {
    shown = first
    shortcuts = []
    save()
  }
}

/// A shortcut's one icon, as the bar draws it.
struct ShortcutIcon: View {
  let shortcut: Shortcut
  var size: CGFloat
  var body: some View {
    ZStack {
      BarIcon(name: "sc.\(shortcut.icon)")
      if shortcut.icon == "key" {
        let cap = shortcut.keys.last.map(Shortcut.capName) ?? ""
        Group {
          if cap == "␣" { Image(systemName: "space").font(.system(size: size * 0.4, weight: .bold)) }
          else { Text(cap).font(.system(size: size * (cap.count > 1 ? 0.32 : 0.46), weight: .bold, design: .rounded)) }
        }
          .minimumScaleFactor(0.4).lineLimit(1).padding(.horizontal, size * 0.16)
      }
    }
    .frame(width: size, height: size)
  }
}

#if !os(tvOS)
/// Look of the editor: the app's own colours, not a system form, so it
/// reads the same on every viewer.
private enum Ink {
  static let well = Color.abyss
  static let tile = Color.raised
  static let line = Color.line
}

/// Edit bar: the bar itself, large, is what you edit. Drag a button along it
/// to move it or off it into the tray; drag from the tray to add. Pick a
/// shortcut to set its name, keys and icon beside it (on a phone, on its
/// own page).
struct EditBar: View {
  @ObservedObject var bar: OwnBar
  let windows: Bool
  @Environment(\.dismiss) private var dismiss
  @State private var picked: String?
  @State private var page: Shortcut?
  @State private var detent: PresentationDetent = .large
  /// Shows the first-time steps again.
  private let steps: () -> Void
  /// How high it may be: it is as high as what it holds, and scrolls where that doesn't fit.
  private let room: CGFloat
  #if os(macOS)
  @State private var high: CGFloat = 638
  #endif
  init(_ bar: OwnBar, windows: Bool, picked: String? = nil, room: CGFloat = .infinity, steps: @escaping () -> Void = {}) {
    (self.bar, self.windows, self.room, self.steps) = (bar, windows, room, steps)
    _picked = State(initialValue: picked)
  }
  #if os(iOS)
  private let d: CGFloat = 40
  #else
  private let d: CGFloat = 44
  #endif

  var body: some View {
    #if os(macOS)
    VStack(alignment: .leading, spacing: 0) {
      header
      ScrollView {
        VStack(spacing: 0) {
          preview
          settings
        }.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { high = $0 }
      }
      .scrollBounceBehavior(.basedOnSize)
      .frame(height: max(200, min(high, room - Self.head)))
    }
    .frame(width: 680)
    // A shortcut left without keys does nothing: it goes.
    .onDisappear { for s in bar.shortcuts where s.keys.isEmpty { bar.remove(s.id) } }
    .background(Color.surface)
    .foregroundStyle(Color.mist)
    .environment(\.colorScheme, .dark)
    #else
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          preview
          label(addTitle)
          tray(columns: 3)
          Text(T("Tap a shortcut on the menu to change it. Drag it off the menu to remove it."))
            .font(.footnote).foregroundStyle(Color.haze)
          Button(T("Show tutorial again")) { dismiss(); steps() }
            .font(.callout).frame(minHeight: 44)
        }.padding(.horizontal, 18).padding(.top, 4)
      }
      .background(Color.surface)
      .navigationTitle(T("Edit quick menu")).navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button(T("Reset")) { bar.reset() } }
        ToolbarItem(placement: .confirmationAction) { Button(T("Done")) { dismiss() }.bold() }
      }
      #if FIXTURE && targetEnvironment(simulator)
      .onAppear {
        if CommandLine.arguments.contains("--ui-new") { page = Shortcut(name: "Speaker", keys: [227, 44], icon: "voice") }
      }
      #endif
      .navigationDestination(item: $page) { s in ShortcutPage(bar: bar, shortcut: s, windows: windows, isNew: bar.shortcut(s.id) == nil) }
    }
    .foregroundStyle(Color.mist)
    .tint(Color.flow)
    .environment(\.colorScheme, .dark)
    .presentationDetents([.medium, .large], selection: $detent)
    .onChange(of: page) { if page != nil { detent = .large } }
    .presentationBackground(Color.surface)
    #endif
  }

  #if os(macOS)
  private static let head: CGFloat = 56
  /// Beside each other, both as high as the higher one.
  private var settings: some View {
    HStack(alignment: .top, spacing: 16) {
      VStack(alignment: .leading, spacing: 8) {
        label(addTitle)
        tray(columns: 3)
        Spacer(minLength: 0)
        Button(T("Reset menu and shortcuts")) { bar.reset(); picked = nil }
          .buttonStyle(.plain).font(.callout).foregroundStyle(Color.haze)
      }.frame(width: 250)
      detail
    }.fixedSize(horizontal: false, vertical: true).padding(18)
  }

  private var header: some View {
    HStack {
      Text(T("Edit quick menu")).font(.title3.weight(.semibold))
      Spacer()
      Button(T("Done")) { dismiss() }
        .buttonStyle(Pill(fill: .flow)).keyboardShortcut(.defaultAction)
    }.padding(.horizontal, 18).frame(height: Self.head)
  }
  #endif

  private var addTitle: String { bar.full ? T("The menu is full. Remove a spot to add another.") : T("Add to the menu") }
  private func label(_ s: String) -> some View {
    Text(s).font(.footnote).foregroundStyle(Color.haze)
  }

  /// The menu as it will look, with its names.
  private var preview: some View {
    #if os(macOS)
    let k: CGFloat = 0.82, wide: CGFloat = 420, high: CGFloat = 250
    #else
    let k: CGFloat = 1, wide: CGFloat = 330, high: CGFloat = 300
    #endif
    let r = bar.example(k), size = 200 * k, h: CGFloat = 24
    let titles = bar.shown.map { bar.shortcut($0)?.title(pc: windows) ?? OwnBar.title($0) }
    let at = r.names(titles.map { CGFloat($0.count) * 7 + 18 }, height: h, screen: 1000)
    return VStack(spacing: 10) {
      ZStack {
        RingBand(ring: r).fill(Color(white: 0.09).opacity(0.92)).frame(width: size, height: size)
        RingBand(ring: r).stroke(.white.opacity(0.12), lineWidth: 1).frame(width: size, height: size)
        ForEach(Array(bar.shown.enumerated()), id: \.element) { i, id in
          let p = r.icon(i)
          chip(id, onBar: true)
            .draggable(id) { chipFace(id).frame(width: d, height: d).background(Circle().fill(Color.raised)) }
            .dropDestination(for: String.self) { items, _ in
              guard let item = items.first else { return false }
              withAnimation(.snappy) { bar.place(item, before: id) }
              return true
            }
            .offset(x: p.x, y: p.y)
          Text(titles[i]).font(.system(size: 12, weight: .medium)).foregroundStyle(Color.haze).fixedSize()
            .offset(x: at[i].x, y: at[i].y).accessibilityHidden(true)
        }
      }
      .frame(width: wide, height: high)
      Text(dragHint).font(.footnote).foregroundStyle(Color.haze)
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 10)
    .background(RoundedRectangle(cornerRadius: 12).fill(Ink.well))
    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Ink.line))
    #if os(macOS)
    .padding(.horizontal, 18)
    #endif
  }
  private var dragHint: String {
    #if os(macOS)
    T("Drag to change the order. Drag a spot off the menu to remove it.")
    #else
    T("Hold and drag to change the order.")
    #endif
  }

  @ViewBuilder private func chipFace(_ id: String) -> some View {
    if id == OwnBar.stays {
      FlowMark(state: .streaming, height: d * 0.4)
    } else if let s = bar.shortcut(id) {
      ShortcutIcon(shortcut: s, size: d * 0.5)
    } else {
      BarIcon(name: OwnBar.icon(id)).frame(width: d * 0.5, height: d * 0.5)
    }
  }

  private func chip(_ id: String, onBar: Bool) -> some View {
    Button {
      picked = id
      #if os(iOS)
      if let s = bar.shortcut(id) { page = s }
      #endif
    } label: {
      chipFace(id).frame(width: d, height: d).contentShape(Circle())
    }
    .buttonStyle(.plain)
    .contextMenu { if id != OwnBar.stays { Button(T("Remove from menu")) { withAnimation(.snappy) { bar.takeOff(id) } } } }
    .overlay(Circle().strokeBorder(Color.flow, lineWidth: 2).opacity(picked == id ? 1 : 0))
    .help(bar.shortcut(id).map { "\($0.title(pc: windows)), \(Shortcut.spell($0.keys, pc: windows))" } ?? OwnBar.title(id))
    .accessibilityLabel(bar.shortcut(id)?.title(pc: windows) ?? OwnBar.title(id))
    #if os(macOS)
    .focusable()
    .onKeyPress(keys: [.leftArrow, .rightArrow, .delete]) { press in
      guard picked == id else { return .ignored }
      switch press.key {
      case .leftArrow: withAnimation(.snappy) { bar.nudge(id, by: -1) }
      case .rightArrow: withAnimation(.snappy) { bar.nudge(id, by: 1) }
      default: withAnimation(.snappy) { bar.takeOff(id) }
      }
      return .handled
    }
    #endif
  }

  /// Everything that can go on the bar, and New shortcut.
  private func tray(columns: Int) -> some View {
    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: columns), spacing: 8) {
      ForEach(bar.tray, id: \.self) { id in
        Button {
          picked = id
          #if os(iOS)
          if let s = bar.shortcut(id) { page = s } else { withAnimation(.snappy) { bar.place(id, before: OwnBar.stays) } }
          #endif
        } label: { tile(id) }
          .buttonStyle(.plain)
          .draggable(id) { chipFace(id).frame(width: d, height: d).background(Circle().fill(Color.raised)) }
          .contextMenu { Button(addTitle) { withAnimation(.snappy) { bar.place(id, before: OwnBar.stays) } } }
      }
      Button { newShortcut() } label: {
        VStack(spacing: 5) {
          BarIcon(name: "plus").frame(width: 20, height: 20)
          Text(T("New shortcut")).font(.caption)
        }
        .frame(maxWidth: .infinity, minHeight: 64)
        .foregroundStyle(Color.flow)
        .background(RoundedRectangle(cornerRadius: 10).strokeBorder(Ink.line, style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
        .contentShape(Rectangle())
      }.buttonStyle(.plain).accessibilityLabel(T("New shortcut"))
    }
    .dropDestination(for: String.self) { items, _ in
      guard let item = items.first, bar.shown.contains(item) else { return false }
      withAnimation(.snappy) { bar.takeOff(item) }
      return true
    }
  }

  private func tile(_ id: String) -> some View {
    VStack(spacing: 4) {
      chipFace(id).frame(width: 20, height: 20)
      Text(bar.shortcut(id)?.title(pc: windows) ?? OwnBar.title(id)).font(.caption).lineLimit(1)
      if let s = bar.shortcut(id) {
        Text(Shortcut.spell(s.keys, pc: windows)).font(.caption2).foregroundStyle(Color.haze).lineLimit(1)
      }
    }
    .padding(.horizontal, 4)
    .frame(maxWidth: .infinity, minHeight: 64)
    .background(RoundedRectangle(cornerRadius: 10).fill(Ink.tile))
    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.flow, lineWidth: 1.5).opacity(picked == id ? 1 : 0))
    .contentShape(Rectangle())
  }

  private func newShortcut() {
    let s = Shortcut(name: "", keys: [], icon: "command")
    #if os(macOS)
    bar.add(s)
    picked = s.id
    #else
    page = s
    #endif
  }

  #if os(macOS)
  /// The picked shortcut's settings, beside the tray.
  @ViewBuilder private var detail: some View {
    ZStack(alignment: .topLeading) {
      // The same height with nothing picked, so that the box doesn't jump.
      ShortcutForm(shortcut: .constant(Shortcut(name: "", keys: [])), windows: windows) {}.hidden()
      if let id = picked, let s = bar.shortcut(id) {
        ShortcutForm(shortcut: Binding(get: { bar.shortcut(id) ?? s }, set: { bar.update($0) }),
                     windows: windows, record: s.keys.isEmpty) {
          bar.remove(id); picked = nil
        }.id(id)
      } else {
        VStack(spacing: 8) {
          Spacer()
          Text(picked.map { $0 == OwnBar.stays ? T("Laminar opens More and can’t be removed.") : T("\(OwnBar.title($0)) is built in. Drag it on or off the menu.") }
               ?? T("Choose a shortcut to change it, or add a new one."))
            .font(.callout).foregroundStyle(Color.haze).multilineTextAlignment(.center)
          Spacer()
        }.frame(maxWidth: .infinity)
      }
    }
    .padding(14)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(RoundedRectangle(cornerRadius: 12).fill(Ink.tile))
  }
  #endif
}

/// A rounded button in the editor's colours.
private struct Pill: ButtonStyle {
  var fill: Color
  func makeBody(configuration: Configuration) -> some View {
    configuration.label.font(.callout.weight(.semibold))
      .foregroundStyle(fill == .flow ? Color.abyss : Color.mist)
      .padding(.horizontal, 14).padding(.vertical, 5)
      .background(Capsule().fill(fill))
      .opacity(configuration.isPressed ? 0.7 : 1)
  }
}

/// A shortcut's name, keys and icon. On a keyboard the keys are set by
/// pressing them; without one, by tapping the modifiers and then a key.
struct ShortcutForm: View {
  @Binding var shortcut: Shortcut
  let windows: Bool
  var record = false
  var delete: (() -> Void)?
  @State private var recording = false
  #if os(macOS)
  @State private var monitor: Any?
  #endif

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      #if os(macOS)
      HStack(spacing: 12) {
        big
        VStack(alignment: .leading, spacing: 4) {
          Text(T("Name")).font(.footnote).foregroundStyle(Color.haze)
          nameField
        }
      }
      #else
      VStack(spacing: 10) { big; nameField.multilineTextAlignment(.center) }.frame(maxWidth: .infinity)
      #endif
      Text(T("Keys")).font(.footnote).foregroundStyle(Color.haze)
      keys
      Text(T("Icon")).font(.footnote).foregroundStyle(Color.haze)
      icons
      #if os(macOS)
      Spacer(minLength: 0)
      HStack {
        if let delete {
          Button(T("Delete shortcut"), action: delete).buttonStyle(.plain).font(.callout).foregroundStyle(Color.coral)
        }
        Spacer()
        Text(T("Saved on this Mac")).font(.footnote).foregroundStyle(Color.haze)
      }
      #endif
    }
    #if os(macOS)
    .onAppear { if record { start() } }
    .onDisappear { stop() }
    #endif
  }

  private var big: some View {
    ShortcutIcon(shortcut: shortcut, size: 26)
      .frame(width: 56, height: 56)
      .background(Circle().fill(Color(white: 0.09).opacity(0.92)))
      .overlay(Circle().strokeBorder(Color.line))
  }

  private var nameField: some View {
    TextField(Shortcut.spell(shortcut.keys, pc: windows).isEmpty ? T("Name") : Shortcut.spell(shortcut.keys, pc: windows), text: $shortcut.name)
      .textFieldStyle(.plain)
      .padding(.horizontal, 10).padding(.vertical, 8)
      .background(RoundedRectangle(cornerRadius: 9).fill(Color.abyss))
      .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.line))
  }

  private func cap(_ s: String) -> some View {
    Text(s).font(.callout.weight(.semibold))
      .padding(.horizontal, 9).frame(minWidth: 28, minHeight: 26)
      .background(RoundedRectangle(cornerRadius: 6).fill(Color.raised))
      .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.line))
  }

  private var parts: [String] {
    shortcut.keys.map { u in
      if let m = Shortcut.modifiers.first(where: { $0.usage == u }) { return windows ? m.pc : m.mac }
      return Shortcut.keyName(u)
    }
  }

  @ViewBuilder private var keys: some View {
    #if os(macOS)
    Button { recording ? stop() : start() } label: {
      HStack(spacing: 6) {
        if shortcut.keys.isEmpty && !recording {
          Text(T("None")).foregroundStyle(Color.haze)
        }
        ForEach(Array(parts.enumerated()), id: \.offset) { cap($0.element) }
        Spacer()
        Text(recording ? T("Press shortcut keys") : T("Click to change")).font(.footnote).foregroundStyle(recording ? Color.flow : Color.haze)
      }
      .padding(.horizontal, 8).frame(height: 40)
      .background(RoundedRectangle(cornerRadius: 9).fill(Color.abyss))
      .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(recording ? Color.flow : Color.line, lineWidth: recording ? 1.5 : 1))
      .contentShape(Rectangle())
    }.buttonStyle(.plain)
    #else
    let mods = Set(shortcut.keys.filter(Shortcut.isModifier))
    let key = shortcut.keys.first { !Shortcut.isModifier($0) }
    VStack(spacing: 8) {
      HStack(spacing: 6) {
        ForEach(Shortcut.modifiers, id: \.usage) { m in
          let on = mods.contains(m.usage)
          Button {
            var next = mods
            if on { next.remove(m.usage) } else { next.insert(m.usage) }
            shortcut.keys = Shortcut.ordered(next, key)
          } label: {
            Text(windows ? m.pc : m.mac).font(.body.weight(.semibold))
              .frame(maxWidth: .infinity, minHeight: 38)
              .foregroundStyle(on ? Color.abyss : Color.haze)
              .background(RoundedRectangle(cornerRadius: 9).fill(on ? Color.flow : Color.abyss))
              .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(on ? Color.flow : Color.line))
          }.buttonStyle(.plain)
        }
      }
      // Space and the other named keys, then letters as on a keyboard;
      // numbers, F-keys and arrows one tap further.
      HStack(spacing: 5) {
        ForEach(Shortcut.keys.prefix(5), id: \.0) { k in keyCap(k, mods: mods, key: key).frame(maxWidth: k.0 == 44 ? .infinity : nil) }
      }
      ForEach(["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"], id: \.self) { row in
        HStack(spacing: 5) {
          ForEach(Array(row), id: \.self) { c in
            keyCap((UInt16(c.asciiValue! - 65 + 4), String(c)), mods: mods, key: key)
          }
        }.padding(.horizontal, row.count == 10 ? 0 : CGFloat(10 - row.count) * 16)
      }
      DisclosureGroup(isExpanded: $more) {
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 5), count: 8), spacing: 5) {
          ForEach(Shortcut.keys.filter { (30...39).contains($0.0) || $0.0 >= 58 }, id: \.0) { k in
            keyCap(k, mods: mods, key: key)
          }
        }.padding(.top, 5)
      } label: {
        Text(T("Numbers, function keys, and arrows")).font(.footnote).foregroundStyle(Color.haze)
      }
    }
    #endif
  }

  #if os(iOS)
  @State private var more = false
  private func keyCap(_ k: (UInt16, String), mods: Set<UInt16>, key: UInt16?) -> some View {
    let on = key == k.0
    return Button { shortcut.keys = Shortcut.ordered(mods, k.0) } label: {
      Text(k.1).font(.subheadline.weight(.semibold)).minimumScaleFactor(0.6).lineLimit(1)
        .padding(.horizontal, k.1.count > 1 ? 8 : 0)
        .frame(maxWidth: k.1.count > 1 ? nil : .infinity, minHeight: 36)
        .frame(maxWidth: k.0 == 44 ? .infinity : nil)
        .foregroundStyle(on ? Color.abyss : Color.mist)
        .background(RoundedRectangle(cornerRadius: 7).fill(on ? Color.flow : Color.abyss))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(on ? Color.flow : Color.line))
    }.buttonStyle(.plain).accessibilityLabel(k.1)
  }
  #endif
  private var icons: some View {
    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 4), count: 8), spacing: 4) {
      ForEach(Shortcut.icons, id: \.self) { name in
        let on = shortcut.icon == name
        Button { shortcut.icon = name } label: {
          ShortcutIcon(shortcut: Shortcut(name: "", keys: shortcut.keys, icon: name), size: 18)
            .foregroundStyle(on ? Color.flow : Color.haze)
            .frame(maxWidth: .infinity, minHeight: 34)
            .background(RoundedRectangle(cornerRadius: 8).fill(on ? Color.abyss : .clear))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.flow, lineWidth: 1.5).opacity(on ? 1 : 0))
            .contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(name)
      }
    }
  }

  #if os(macOS)
  /// Mac key codes of the keys a shortcut can end in, as USB usages.
  static let macKeys: [UInt16: UInt16] = {
    var m: [UInt16: UInt16] = [49: 44, 36: 40, 53: 41, 48: 43, 51: 42, 123: 80, 124: 79, 126: 82, 125: 81]
    let letters: [UInt16] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6]
    for (i, c) in letters.enumerated() { m[c] = UInt16(4 + i) }
    let digits: [UInt16] = [18, 19, 20, 21, 23, 22, 26, 28, 25, 29]
    for (i, c) in digits.enumerated() { m[c] = UInt16(30 + i) }
    let f: [UInt16] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
    for (i, c) in f.enumerated() { m[c] = UInt16(58 + i) }
    return m
  }()
  private func start() {
    guard monitor == nil else { return }
    recording = true
    monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown]) { e in
      guard let key = ShortcutForm.macKeys[e.keyCode] else { return nil }
      var mods = Set<UInt16>()
      let f = e.modifierFlags
      if f.contains(.control) { mods.insert(224) }
      if f.contains(.option) { mods.insert(226) }
      if f.contains(.shift) { mods.insert(225) }
      if f.contains(.command) { mods.insert(227) }
      shortcut.keys = Shortcut.ordered(mods, key)
      if shortcut.icon == "command" && mods.isEmpty { shortcut.icon = "key" }
      stop()
      return nil
    }
  }
  private func stop() {
    if let monitor { NSEvent.removeMonitor(monitor) }
    monitor = nil
    recording = false
  }
  #endif
}

#if os(iOS)
/// A shortcut on its own page (phones): New shortcut, or one to change.
struct ShortcutPage: View {
  @ObservedObject var bar: OwnBar
  @State var shortcut: Shortcut
  let windows: Bool
  let isNew: Bool
  @Environment(\.dismiss) private var dismiss
  var body: some View {
    ScrollView {
      ShortcutForm(shortcut: $shortcut, windows: windows).padding(18)
      if !isNew {
        Button(T("Delete shortcut"), role: .destructive) { bar.remove(shortcut.id); dismiss() }
          .foregroundStyle(Color.coral).padding(.bottom, 24)
      }
    }
    .background(Color.surface)
    .navigationTitle(isNew ? T("New shortcut") : (shortcut.name.isEmpty ? T("Shortcut") : shortcut.name))
    .navigationBarTitleDisplayMode(.inline)
    .navigationBarBackButtonHidden(isNew)
    .toolbar {
      if isNew {
        ToolbarItem(placement: .cancellationAction) { Button(T("Cancel")) { dismiss() } }
        ToolbarItem(placement: .confirmationAction) {
          Button(T("Add")) { bar.add(named); dismiss() }.bold().disabled(shortcut.keys.isEmpty)
        }
      }
    }
    .onDisappear { if !isNew { bar.update(named) } }
  }
  private var named: Shortcut {
    var s = shortcut
    if s.name.trimmingCharacters(in: .whitespaces).isEmpty { s.name = Shortcut.spell(s.keys, pc: windows) }
    return s
  }
}
#endif
#endif
