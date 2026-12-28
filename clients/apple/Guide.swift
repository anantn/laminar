#if os(macOS)
import AppKit
import SwiftUI

// The steps in System Settings that give Laminar a permission, in a small
// panel beside its window. The panel follows that window, marks the step the
// person is at, and leaves by itself once macOS says yes. It only shows and
// never clicks: the person decides, in macOS's own dialogs. macOS 27.3 takes no
// app dragged into these lists, so Laminar asks and macOS offers it by name.
//
// The idea is from OpenAI's Codex app. Finding the step from window sizes
// and the place beside the dialogs are adapted from AccessGuide (MIT, see THIRD-PARTY.md).

/// What the window server says about System Settings without any permission: no titles, no contents.
struct GuideScene: Equatable {
  /// The dialogs on top of its window, in points.
  var sheets: [CGSize] = []
  /// The menu behind + is open.
  var menu = false
  /// The file list behind "Choose App…" is open.
  var picker = false
}

struct GuidePlan: Equatable {
  var title: String
  var steps: [String]
  /// For when macOS doesn't offer Laminar.
  var missing: String
  /// For when the file window is open: how macOS offers it without.
  var easier: String
  /// macOS's dialogs in 27.3, by size. Only a hint: every step stays readable.
  /// nil: nothing says so, keep the step.
  var step: (GuideScene) -> Int?

  static func == (a: Self, b: Self) -> Bool { a.title == b.title }

  static func of(_ id: String, _ version: OperatingSystemVersion = ProcessInfo.processInfo.operatingSystemVersion) -> GuidePlan {
    let picks = ControlAccess.asks(version)
    if id == "control" && picks {
      return GuidePlan(
        title: T("Let your devices control this Mac"),
        steps: [T("Click **+** below the list and choose **Laminar**."),
                T("Click **Override System Protections**, not Choose Apps."),
                T("macOS lists what full control includes. Scroll down, click **OK** for each item, and then click **Allow System & App Protection Override**."),
                T("Enter your password and click **Modify Settings**.")],
        missing: T("Don’t see Laminar?"),
        easier: T("If **Laminar** is under Recently Requested, click **Cancel**, then **+**, and choose **Laminar**.")
      ) { s in
        if s.menu || s.picker { return 0 }
        if s.sheets.contains(where: { $0.width < 350 && $0.height >= 330 }) { return 3 }
        if let choice = s.sheets.first(where: { (470...580).contains($0.width) }) { return choice.height > 460 ? 2 : 1 }
        return s.sheets.isEmpty ? 0 : nil
      }
    }
    let title = id == "control" ? T("Let your devices control this Mac") : T("Let your devices see this screen")
    var steps = [
      id == "control" ? T("Turn on **Laminar** in the list.") : T("Turn on **Laminar** in the upper list."),
      T("Use Touch ID or enter your password.")]
    if id != "control" { steps.append(T("If macOS asks to quit Laminar, click **Later**.")) }
    let last = steps.count - 1
    return GuidePlan(
      title: title, steps: steps,
      missing: T("Don’t see Laminar in the list?"),
      easier: T("If **Laminar** is already in the list, click **Cancel** and turn it on there.")
    ) { s in
      if s.menu || s.picker { return 0 }
      guard let sheet = s.sheets.first(where: { $0.width < 350 }) else { return s.sheets.isEmpty ? 0 : nil }
      return last == 2 && sheet.height < 330 ? 2 : 1
    }
  }
}

@MainActor final class PermissionGuide: ObservableObject {
  /// The permission it is showing the way to.
  @Published private(set) var id: String?
  @Published private(set) var step = 0
  @Published private(set) var picking = false
  /// macOS allows it, but only for some apps.
  @Published private(set) var limited = false
  @Published private(set) var asked = false
  /// Has Laminar ask macOS for this permission once more.
  var ask: (String) -> Void = { _ in }
  let app: URL
  /// Which dialogs macOS shows. The tests set it.
  var version = ProcessInfo.processInfo.operatingSystemVersion
  private var panel: NSPanel?
  private var timer: Timer?
  private var from = NSPoint.zero
  private var settings: CGWindowID?
  private var unclear: Date?
  private var next: String??
  /// Its sheets keep the page from changing, so the next one waits for them.
  private var busy = false

  init(app: URL) { self.app = app }

  static let system = "com.apple.systempreferences"
  /// The program that shows macOS's own question.
  static let question = "universalAccessAuthWarn.app"
  static func page(_ id: String) -> URL {
    let pane = id == "control" ? ControlAccess.page : id == "screen" ? "Privacy_ScreenCapture" : "Privacy" // English
    return URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)")!
  }

  /// When to open the page. macOS may put its own question first, which has a
  /// button for that, but it does so only once, and nothing says whether it will.
  private var opening: Date?

  func show(_ id: String) {
    if self.id == nil { from = NSEvent.mouseLocation }
    begin(id)
    opening = Date(timeIntervalSinceNow: 6)  // The engine may have to start first.
    timer?.invalidate()
    timer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in MainActor.assumeIsolated { self.look() } }
  }

  /// The engine has just asked macOS.
  func wasAsked(_ id: String) {
    guard id == self.id, opening != nil else { return }
    let silent = id == "control" && ControlAccess.asks(version)
    opening = Date(timeIntervalSinceNow: silent ? 0.2 : 1)
  }

  func begin(_ id: String) {
    (self.id, step, picking, next, unclear, asked) = (id, 0, false, nil, nil, false)
    if let panel { panel.contentView = Hosting(rootView: GuideCard(guide: self, plan: .of(id, version))) }
  }

  func again() {
    guard let id else { return }
    ask(id)
    asked = true
    DispatchQueue.main.asyncAfter(deadline: .now() + 6) { self.asked = false }
  }

  /// What is still to be allowed, in order. Goes on to the next, or ends.
  func missing(_ steps: [ShareStep]) {
    let ids = steps.map(\.id), limited = steps.contains { $0.id == id && $0.limited == true }
    if limited != self.limited { self.limited = limited }
    guard let id, !ids.contains(id) else { next = nil; return }
    if next == nil { next = .some(ids.first) }
  }

  func end() {
    timer?.invalidate()
    panel?.orderOut(nil)
    (timer, panel, settings, id, next, opening) = (nil, nil, nil, nil, nil, nil)
  }

  private func look() {
    let pid = NSRunningApplication.runningApplications(withBundleIdentifier: Self.system).first?.processIdentifier
    let all = pid == nil && opening == nil ? [] : GuideWindow.visible()
    if let opening, let id {
      // One from before may still lie behind our window.
      let front = all.first { $0.layer == 0 && $0.id != panel.map { CGWindowID($0.windowNumber) } }
      if let front, NSRunningApplication(processIdentifier: front.pid)?.bundleURL?.lastPathComponent == Self.question { self.opening = nil }
      else if opening < Date() { self.opening = nil; NSWorkspace.shared.open(Self.page(id)) }
    }
    let own = all.filter { $0.pid == pid }
    let main = own.last { $0.layer == 0 && (settings == nil || settings == $0.id) }
    let over = main.map { main in own.prefix { $0.id != main.id }.filter { $0.frame.intersects(main.frame) } } ?? []
    if let next, over.isEmpty {
      if let next { begin(next); opening = Date(timeIntervalSinceNow: 2); ask(next) } else {
        end()
        NSApp.activate()
        return
      }
    }
    guard let main else {
      panel?.orderOut(nil)
      // Closed by the person: the page's button starts again.
      if let settings, !GuideWindow.exists(settings) { end() }
      return
    }
    settings = main.id
    // Another app, or a password dialog of macOS's own, is in front.
    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == main.pid else { panel?.orderOut(nil); return }
    let picker = over.contains { $0.layer == 8 && $0.frame.width > 500 }
    let menu = all.contains { $0.layer == 101 && $0.frame.intersects(main.frame) }
    take(GuideScene(sheets: over.filter { $0.layer == 0 }.map(\.frame.size), menu: menu, picker: picker))
    // The file window is wide, and while it is open nobody needs the page behind it.
    let files = over.first { $0.layer == 8 && $0.frame.width > 500 }
    place(beside: files?.frame ?? main.frame, over: files != nil ? [] : over.filter { $0.layer == 0 || $0.layer == 8 }.map(\.frame))
  }

  /// Between two dialogs there is a moment with none: that isn't a step back.
  func take(_ scene: GuideScene, now: Date = Date()) {
    guard let id else { return }
    if picking != scene.picker { picking = scene.picker }
    guard let at = GuidePlan.of(id, version).step(scene), at != step else { unclear = nil; return }
    if at < step {
      let since = unclear ?? now
      unclear = since
      if now.timeIntervalSince(since) < 0.7 { return }
    }
    unclear = nil
    step = at
  }

  private func place(beside main: CGRect, over: [CGRect]) {
    guard let first = NSScreen.screens.first else { return }
    func flip(_ r: CGRect) -> CGRect { CGRect(x: r.minX, y: first.frame.maxY - r.maxY, width: r.width, height: r.height) }
    let anchor = flip(main)
    let screen = NSScreen.screens.first { $0.frame.contains(CGPoint(x: anchor.midX, y: anchor.midY)) } ?? first
    let new = panel == nil
    let panel = self.panel ?? make()
    let size = panel.contentView!.fittingSize
    let frame = Self.spot(size, avoiding: [anchor] + over.map(flip), in: screen.visibleFrame.insetBy(dx: 8, dy: 8))
    if new && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
      // It comes out of the button that was clicked.
      panel.setFrame(CGRect(origin: CGPoint(x: from.x - size.width / 2, y: from.y - size.height / 2), size: size), display: true)
      panel.alphaValue = 0
      panel.orderFrontRegardless()
      busy = true
      NSAnimationContext.runAnimationGroup { motion in
        motion.duration = 0.45
        motion.timingFunction = CAMediaTimingFunction(controlPoints: 0.2, 0.9, 0.25, 1)
        panel.animator().setFrame(frame, display: true)
        panel.animator().alphaValue = 1
      } completionHandler: { MainActor.assumeIsolated { self.busy = false } }
      return
    }
    guard !busy else { return }
    if panel.frame != frame { panel.setFrame(frame, display: true) }
    if !panel.isVisible { panel.orderFrontRegardless() }
  }

  /// Beside the window on the side with room, else wherever nothing of it is covered.
  static func spot(_ size: CGSize, avoiding windows: [CGRect], in area: CGRect) -> CGRect {
    let main = windows[0], gap: CGFloat = 12
    let top = min(area.maxY, main.maxY) - size.height
    let xs: [CGFloat] = [main.maxX + gap, main.minX - gap - size.width, main.maxX - size.width]
      + windows.dropFirst().flatMap { [$0.maxX + gap, $0.minX - gap - size.width] } + [area.maxX - size.width, area.minX]
    let ys: [CGFloat] = [top, main.minY - gap - size.height, main.maxY + gap, area.minY, area.maxY - size.height]
    for y in ys {
      for x in xs {
        let spot = CGRect(origin: CGPoint(x: x, y: Swift.max(area.minY, y)), size: size).integral
        if area.contains(spot), !windows.contains(where: { $0.intersects(spot) }) { return spot }
      }
    }
    // No room, as with a full-screen window: over its sidebar, which these steps don't need.
    return CGRect(x: max(area.minX, main.minX + gap), y: max(area.minY, main.minY + gap), width: size.width, height: size.height).integral
  }

  private func make() -> NSPanel {
    let panel = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    (panel.isOpaque, panel.backgroundColor, panel.hasShadow) = (false, .clear, true)
    panel.hidesOnDeactivate = false
    panel.isReleasedWhenClosed = false
    panel.becomesKeyOnlyIfNeeded = true
    panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.modalPanelWindow)) + 1)
    panel.contentView = Hosting(rootView: GuideCard(guide: self, plan: .of(id ?? "screen", version)))
    self.panel = panel
    return panel
  }

  private final class Hosting: NSHostingView<GuideCard> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
  }
}

struct GuideWindow {
  let id: CGWindowID, layer: Int, frame: CGRect, pid: pid_t

  static func exists(_ id: CGWindowID) -> Bool {
    (CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [Any])?.isEmpty == false
  }
  /// Front to back.
  static func visible() -> [Self] {
    let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String: Any]] ?? []
    return all.compactMap {
      guard let id = $0[kCGWindowNumber as String] as? CGWindowID, let layer = $0[kCGWindowLayer as String] as? Int,
            let pid = $0[kCGWindowOwnerPID as String] as? pid_t, let bounds = $0[kCGWindowBounds as String] as? NSDictionary,
            let frame = CGRect(dictionaryRepresentation: bounds), frame.width > 60, frame.height > 28 else { return nil }
      return Self(id: id, layer: layer, frame: frame, pid: pid)
    }
  }
}

struct GuideCard: View {
  @ObservedObject var guide: PermissionGuide
  let plan: GuidePlan
  @State private var copied = false
  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(alignment: .firstTextBaseline) {
        Text(plan.title).font(.headline).fixedSize(horizontal: false, vertical: true)
        Spacer(minLength: 8)
        Button { guide.end() } label: { Image(systemName: "xmark").font(.caption.weight(.bold)) }
          .buttonStyle(.plain).foregroundStyle(.secondary).help(T("Close")).accessibilityLabel(T("Close"))
      }
      if guide.limited && guide.step == 0 && !guide.picking {
        Text(styled(T("Laminar can only control some apps right now. Select Laminar in the list and click **−** first.")))
          .foregroundStyle(Color.lostText).fixedSize(horizontal: false, vertical: true)
      }
      if !guide.picking {
        VStack(alignment: .leading, spacing: 4) {
          ForEach(plan.steps.indices, id: \.self) { row($0) }
        }.padding(.horizontal, -8)
      }
      help
    }
    .padding(16).frame(width: 300)
    .background(Color(nsColor: .windowBackgroundColor), in: .rect(cornerRadius: 18))
    .overlay { RoundedRectangle(cornerRadius: 18).strokeBorder(.separator) }
    .animation(.easeOut(duration: 0.2), value: guide.step)
    .animation(.easeOut(duration: 0.2), value: guide.picking)
  }

  private func row(_ i: Int) -> some View {
    let now = guide.step == i, done = guide.step > i
    return HStack(alignment: .firstTextBaseline, spacing: 10) {
      Group { if done { Image(systemName: "checkmark").font(.caption.weight(.bold)) } else { Text("\(i + 1)").font(.callout.weight(.semibold)) } }
        .foregroundStyle(now ? AnyShapeStyle(Color(nsColor: .windowBackgroundColor)) : AnyShapeStyle(done ? Color.live : .secondary))
        .frame(width: 22, height: 22)
        .background(now ? AnyShapeStyle(Color.live) : AnyShapeStyle(.quaternary), in: .circle)
      Text(styled(plan.steps[i])).foregroundStyle(now ? .primary : .secondary).fixedSize(horizontal: false, vertical: true)
      Spacer(minLength: 0)
    }
    .padding(8).background(now ? Color.live.opacity(0.12) : .clear, in: .rect(cornerRadius: 10))
    .accessibilityElement(children: .combine).accessibilityAddTraits(now ? .isSelected : [])
  }

  /// For when macOS doesn't offer Laminar by name.
  @ViewBuilder private var help: some View {
    if guide.picking {
      VStack(alignment: .leading, spacing: 12) {
        Text(styled(plan.easier)).fixedSize(horizontal: false, vertical: true)
        Divider()
        HStack(alignment: .firstTextBaseline) {
          Text(styled(T("Still don’t see it? Copy its location, press **⇧⌘G**, then **⌘V**, and then **Return** twice."))).fixedSize(horizontal: false, vertical: true)
          Spacer(minLength: 8)
          Button(copied ? T("Copied") : T("Copy")) {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(guide.app.path, forType: .string)
            copied = true
          }.controlSize(.small)
        }.font(.footnote).foregroundStyle(.secondary)
      }
      .onAppear { copied = false }
    } else if guide.step == 0 {
      HStack(alignment: .firstTextBaseline) {
        Text(guide.asked ? T("Check System Settings again.") : plan.missing).fixedSize(horizontal: false, vertical: true)
        Spacer(minLength: 8)
        if !guide.asked { Button(T("Ask macOS again")) { guide.again() }.controlSize(.small) }
      }.font(.footnote).foregroundStyle(.secondary)
    }
  }
}
#endif
