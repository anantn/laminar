import ServiceManagement
import SwiftUI
import UserNotifications

struct PairedDevice: Identifiable {
  let id, name: String
  /// The devices it let in, which go with it when it is removed.
  var added: [String] = []

  static func list(_ settings: LiveSettings) -> [Self] {
    var copy = settings
    var buffer = [CChar](repeating: 0, count: 2048)
    guard live_viewers(&copy, &buffer) == 1 else { return [] }
    return String(cString: buffer).split(separator: "\n").map {
      let id = String($0.prefix(16))
      var added = [CChar](repeating: 0, count: 2048)
      let some = live_viewer_added(&copy, id, &added) == 1
      return Self(id: id, name: String($0.dropFirst(18)),
                  added: some ? String(cString: added).split(separator: "\n").map(String.init) : [])
    }
  }
}

@MainActor final class HostMenu: NSObject, ObservableObject {
  static let shared = HostMenu()
  /// A viewer is being served (set by the host's session loop).
  nonisolated(unsafe) static var serving = false
  private var item: NSStatusItem?
  private let popover = NSPopover()
  var name = ""
  private let dot = CALayer()
  private var notification: String?
  @Published var viewers: [PairedDevice] = []
  @Published var watching: PairedDevice? { didSet { updateStatus() } }
  @Published var stats = ""
  @Published var state = LinkState.ready { didSet { updateStatus() } }
  @Published var code = ""
  @Published var paired = ""
  @Published var until = Date.distantPast
  @Published var locked = false
  @Published var words = ""
  @Published var devices = false
  /// New devices that show a code to type here, and how long until one is
  /// taken again after wrong ones.
  @Published var asks: [AskRequest] = []
  @Published var wait: UInt32 = 0
  @Published var news: [LetIn] = []
  /// The core's list of them; its functions may be called from any thread.
  var desk: OpaquePointer?
  /// Saves a device that a paired one let in: 1, 0 refused, -1 not saved.
  var letIn: (String) -> Int32 = { _ in 0 }
  @Published var error = ""
  @Published var login = false
  /// Kept running by the app's Share switch, with its own way to quit.
  static var shareSwitch = false
  static var quit: () -> Void = { NSApp.terminate(nil) }
  /// This Mac shows 8 digits to type on the viewer. Off:
  /// the new device shows its own (docs/pairing.md).
  static var showsCode = false
  @Published var allow = true {
    didSet {
      if !allow { decide(false); clearNotification() }
      if item != nil { UserDefaults.standard.set(allow, forKey: "allowPairing") }
    }
  }
  @Published var audio = true {
    didSet {
      shareAudio(audio)
      if item != nil && audioAvailable { UserDefaults.standard.set(audio, forKey: "shareAudio") }
    }
  }
  // Session logs (numbers only), from the next session on.
  @Published var logs = true {
    didSet {
      _ = live_logs(logs ? 1 : 0)
      if item != nil { UserDefaults.standard.set(logs, forKey: "logs") }
    }
  }
  var audioAvailable = true
  var shareAudio: (Bool) -> Void = { _ in }
  var end: () -> Void = {}
  /// End the session for a reason the viewer is told (live_end: 2 Disconnect,
  /// 3 removed, 4 restarting).
  var endFor: (Int32) -> Void = { _ in }
  /// The device, and whether those it let in stay.
  var remove: (String, Bool) -> Void = { _, _ in }
  private var answer: ((Bool) -> Void)?
  private let toast = Toast()

  // The authenticated contact is first. A viewer removed while live_open was
  // waiting must neither start capture nor reappear in a newly saved vault.
  // `new`: the devices whose pairing this open brought (live_paired_now).
  func accept(_ settings: inout LiveSettings, new: [String]) -> Bool {
    let opened = PairedDevice.list(settings)
    guard new.isEmpty || allow, let viewer = opened.first else { return false }
    // Everyone in the menu's list stays, and those that paired just now.
    // Each removed device goes by itself: the list already says who went along.
    let kept = Set(viewers.map(\.id) + new)
    guard kept.contains(viewer.id),
          opened.filter({ !kept.contains($0.id) }).allSatisfy({ live_remove_viewer_only(&settings, $0.id) == 1 })
    else { return false }
    viewers = PairedDevice.list(settings)
    watching = viewer
    state = .connecting
    stats = ""
    if item != nil { UserDefaults.standard.set(Date(), forKey: viewer.id) }
    if new.contains(viewer.id) {
      paired = viewer.name
      DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
        guard !self.paired.isEmpty else { return }
        self.paired = ""
        self.popover.performClose(nil)
      }
    }
    return true
  }

  func install(name: String, audio: Bool) {
    self.name = name
    audioAvailable = audio
    let defaults = UserDefaults.standard
    defaults.register(defaults: ["allowPairing": true, "shareAudio": true, "logs": true])
    logs = defaults.bool(forKey: "logs")
    allow = defaults.bool(forKey: "allowPairing")
    self.audio = audio && defaults.bool(forKey: "shareAudio")
    login = SMAppService.mainApp.status == .enabled
    let status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    item = status
    let image = Bundle.main.image(forResource: "mono-glyph") ?? NSImage(systemSymbolName: "water.waves", accessibilityDescription: "Laminar")
    image?.isTemplate = true
    image?.size = NSSize(width: 20, height: 20)
    status.button?.image = image
    updateStatus()
    status.button?.target = self
    status.button?.action = #selector(toggle)
    status.button?.wantsLayer = true
    dot.backgroundColor = NSColor(Color.flow).cgColor
    dot.cornerRadius = 2.5
    dot.isHidden = true
    status.button?.layer?.addSublayer(dot)
    popover.behavior = .transient
    popover.appearance = NSAppearance(named: .darkAqua)
    let controller = NSHostingController(rootView: HostPopover(menu: self))
    controller.sizingOptions = [.preferredContentSize]
    popover.contentViewController = controller
  }

  private func updateStatus() {
    item?.button?.toolTip = "\(name) · \(state.name)"
    guard let button = item?.button else { return }
    dot.frame = CGRect(x: button.bounds.maxX - 6, y: button.isFlipped ? button.bounds.maxY - 6 : 1, width: 5, height: 5)
    dot.isHidden = state != .streaming || watching == nil
  }

  @objc private func toggle() {
    if popover.isShown { popover.performClose(nil) } else { show() }
  }

  private func show() {
    devices = false
    refresh()
    if item != nil { login = SMAppService.mainApp.status == .enabled }
    if let button = item?.button, !popover.isShown {
      paired = ""
      popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
    }
  }

  func setLogin(_ enabled: Bool) {
    Task {
      do {
        if enabled { try SMAppService.mainApp.register() }
        else { try await SMAppService.mainApp.unregister() }
        error = SMAppService.mainApp.status == .requiresApproval
          ? T("Allow Laminar in System Settings → Login Items.") : ""
      } catch { self.error = error.localizedDescription }
      login = SMAppService.mainApp.status == .enabled
    }
  }

  // No connection here needs a comparison. Keep the main loop free while the listener waits.
  func compare(_ text: String, seconds: UInt32, reply: @escaping (Bool) -> Void) {
    guard allow else { reply(false); return }
    words = text
    answer = reply
    show()
    DispatchQueue.main.asyncAfter(deadline: .now() + Double(seconds)) {
      if self.words == text { self.decide(false) }
    }
  }

  func decide(_ approved: Bool) {
    words = ""
    answer?(approved)
    answer = nil
  }

  private func clearNotification() {
    guard let id = notification else { return }
    notification = nil
    UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [id])
  }

  private func notify() {
    let id = UUID().uuidString
    notification = id
    Task {
      let center = UNUserNotificationCenter.current()
      let settings = await center.notificationSettings()
      guard notification == id, settings.authorizationStatus == .authorized else { return }
      // The knock is anonymous until the viewer authenticates.
      let content = UNMutableNotificationContent()
      content.body = Self.showsCode ? T("Laminar pairing code: \(grouped)") : AskCard.tooOld
      try? await center.add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
      if notification != id { center.removeDeliveredNotifications(withIdentifiers: [id]) }
    }
  }

  /// The core's list as it is now.
  func refresh() {
    guard let desk else { return }
    func read<T: Decodable>(_ get: (OpaquePointer, UnsafeMutablePointer<CChar>, Int) -> Int) -> [T] {
      var text = [CChar](repeating: 0, count: 16384)
      let n = get(desk, &text, text.count)
      guard n > 0, n < text.count else { return [] }
      return (try? JSONDecoder().decode([T].self, from: Data(String(cString: text).utf8))) ?? []
    }
    let asks: [AskRequest] = read { live_desk_list($0, $1, $2) }
    let news: [LetIn] = read { live_desk_news($0, $1, $2) }
    let wait = live_desk_wait(desk)
    // The countdown alone draws nothing new: the card doesn't show it.
    if asks.map({ [$0.name, $0.address, "\($0.id) \($0.again)"] }) != self.asks.map({ [$0.name, $0.address, "\($0.id) \($0.again)"] }) { self.asks = asks }
    if news != self.news { self.news = news }
    if wait != self.wait { self.wait = wait }
  }
  /// The core answers within a moment; its next prompt says how it went.
  func type(_ code: String, for id: UInt32) {
    guard allow, let desk else { return }
    _ = live_desk_type(desk, id, code)
    refresh()
  }
  func decline(_ id: UInt32) {
    guard let desk else { return }
    live_desk_decline(desk, id)
  }
  func sawNews() {
    guard let desk else { return }
    live_desk_seen(desk)
    refresh()
  }

  var grouped: String { "\(code.prefix(4)) \(code.suffix(4))" }
  func close() { popover.performClose(nil) }
  func prompt(_ event: Int32, _ text: String, _ seconds: UInt32) -> Int32 {
    switch event {
    case 0:
      clearNotification()
      toast.hide()
      code = ""
      locked = false
      // The gate starts its deadline before dispatching to the main queue.
      // A successful handshake clears early, just before accept supplies the name.
      if until.timeIntervalSinceNow < 0.1 { close() }
    case 1, 3:
      guard allow else { return 0 }
      clearNotification()
      paired = ""
      locked = event == 3
      until = Date().addingTimeInterval(Double(seconds))
      code = text
      // Someone is streaming this screen, maybe in a game: no popover that
      // could take focus or keys, just a small notice that leaves by itself.
      // The code stays in the menu. It shows once per code opened (a knock
      // while one is open shows nothing new).
      if HostMenu.serving {
        toast.show(locked ? T("Laminar pairing locked for 30 seconds") : Self.showsCode ? T("Laminar pairing code: \(grouped)") : AskCard.tooOld)
      } else if item != nil && !locked && !NSMenu.menuBarVisible() && !popover.isShown { notify() } else { show() }
    case 4: break // The host's ID is not part of the code card.
    case 5:
      let known = Set(asks.map(\.id))
      guard allow || text == "[]" else { return 0 }
      asks = (try? JSONDecoder().decode([AskRequest].self, from: Data(text.utf8))) ?? []
      refresh()
      if asks.isEmpty {
        if HostMenu.serving { toast.hide() }
        break
      }
      guard let new = asks.first(where: { !known.contains($0.id) }), !new.again else { break }
      paired = ""
      // The popover opens without making this app the active one, so the
      // keyboard stays where it is; over a session only the small notice.
      if HostMenu.serving {
        toast.show(T("\(new.name) wants to use this Mac. Type its code in Laminar’s menu."))
      } else { show() }
    case 6:
      let answer = allow ? letIn(text) : 0
      if answer == 1, !text.contains("\"by\":\"\"") { // not one that paired with a code
        // The core counts it as news right after this returns.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
          self.refresh()
          if let one = self.news.last { self.toast.show(T("\(one.by) let \(one.name) use this Mac")) }
        }
      }
      return answer
    default: return 0
    }
    return 1
  }
}

struct HostPopover: View {
  @ObservedObject var menu: HostMenu
  @State private var hovered = ""
  @State var removal: PairedDevice?

  private func row(_ id: String, @ViewBuilder content: () -> some View) -> some View {
    HStack(spacing: 8, content: content).frame(maxWidth: .infinity, minHeight: 28, alignment: .leading)
      .contentShape(Rectangle())
      .background((hovered == id ? AnyShapeStyle(.fill.tertiary) : AnyShapeStyle(.clear)), in: RoundedRectangle(cornerRadius: 6).inset(by: -6))
      .onHover { if $0 { hovered = id } else if hovered == id { hovered = "" } }
  }
  private func setting(_ label: String, _ value: Binding<Bool>) -> some View {
    row(label) {
      Toggle(isOn: value) { Text(label).frame(maxWidth: .infinity, alignment: .leading) }
        .toggleStyle(.switch).controlSize(.mini)
    }
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: 12) {
        FlowMark(state: menu.state, height: 22)
        Text(menu.name).font(.headline).lineLimit(1)
        Spacer()
        Text(menu.state.name).foregroundStyle(menu.state.tint)
      }.padding(.bottom, 16)
      if menu.devices {
        devices
      } else {
        if active {
          VStack(spacing: 8) { activity }.multilineTextAlignment(.center).frame(maxWidth: .infinity)
            .padding(14).background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 10)).padding(.bottom, 8)
        }
        Button { menu.devices = true } label: {
          row("devices") {
            Text(T("Paired devices"))
            Spacer()
            Text("\(menu.viewers.count)").foregroundStyle(.secondary)
            Image(systemName: "chevron.right").foregroundStyle(.secondary)
          }
        }
        setting(T("Let new devices pair"), $menu.allow)
        setting(T("Share sound"), $menu.audio).disabled(!menu.audioAvailable)
        // The app's Share switch opens it at login already.
        if !HostMenu.shareSwitch {
          setting(T("Open at login"), Binding(get: { menu.login }, set: menu.setLogin))
        }
        setting(T("Keep session logs"), $menu.logs)
      }
      if !menu.error.isEmpty { Text(menu.error).foregroundStyle(.secondary) }
      Divider().padding(.vertical, 8)
      Button { HostMenu.quit() } label: {
        row("quit") { Text(T("Quit Laminar")); Spacer(); Text("⌘Q").foregroundStyle(.secondary) }
      }.keyboardShortcut("q")
    }.buttonStyle(.plain).padding(14).frame(width: 300)
      // Its whole height always: a confirm card that grows the panel never
      // lies over the rows round it.
      .fixedSize(horizontal: false, vertical: true)
      .onExitCommand { menu.close() }.onDisappear { removal = nil }
  }
  private var active: Bool {
    menu.watching != nil || !menu.paired.isEmpty || !menu.news.isEmpty || !menu.asks.isEmpty || menu.state == .unreachable ||
      (menu.allow && (menu.locked || !menu.code.isEmpty || !menu.words.isEmpty))
  }
  @ViewBuilder private var activity: some View {
    if !menu.news.isEmpty {
      LetInCard(news: menu.news) { menu.sawNews() }
      if !menu.asks.isEmpty || current { Divider() }
    }
    if let ask = menu.asks.first, menu.allow {
      AskCard(request: ask, wait: menu.wait, type: { menu.type($0, for: ask.id) }, decline: { menu.decline(ask.id) })
        .id("\(ask.id) \(ask.again)")
      if menu.asks.count > 1 { Text(T("\(menu.asks.count - 1) more waiting")).font(.footnote).foregroundStyle(.secondary) }
      if current { Divider() }
    }
    session
  }
  private var current: Bool { menu.watching != nil || !menu.paired.isEmpty || !menu.words.isEmpty || !menu.code.isEmpty }
  @ViewBuilder private var session: some View {
    if !menu.paired.isEmpty {
      Text(T("Paired with \(menu.paired) ✓"))
    } else if let viewer = menu.watching {
      HStack {
        VStack(alignment: .leading, spacing: 4) {
          Text(viewer.name).fontWeight(.semibold).lineLimit(1)
          if !menu.stats.isEmpty { Text(menu.stats).font(.callout.monospacedDigit()).foregroundStyle(.secondary) }
        }
        Spacer()
        Button(T("Disconnect"), role: .destructive, action: menu.end).buttonStyle(.bordered).controlSize(.small)
      }
    } else if !menu.words.isEmpty {
      Text(T("Does the new device show the same words?")).foregroundStyle(.secondary)
      Text(menu.words).fontWeight(.semibold)
      HStack {
        Button(T("Decline")) { menu.decide(false) }.buttonStyle(.bordered)
        Button(T("Pair")) { menu.decide(true) }.buttonStyle(.borderedProminent)
      }
    } else if menu.locked {
      TimelineView(.periodic(from: .now, by: 1)) { now in
        let left = max(0, Int(menu.until.timeIntervalSince(now.date).rounded(.up)))
        Text(T("Pairing locked. Try again in \(left) s.")).monospacedDigit()
      }
    } else if !menu.code.isEmpty && !HostMenu.showsCode {
      Text(AskCard.tooOld).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    } else if !menu.code.isEmpty {
      Text(menu.grouped).font(.system(size: 34, weight: .medium, design: .monospaced))
      Expiry(until: menu.until, short: true)
    } else if menu.state == .unreachable { Text(T("Not reachable. Trying again…")) }
  }
  @ViewBuilder private var devices: some View {
    Button { removal = nil; menu.devices = false } label: {
      row("back") { Label(T("Paired devices"), systemImage: "chevron.left") }
    }
    if menu.viewers.isEmpty { Text(T("None yet")).foregroundStyle(.secondary) }
    ForEach(menu.viewers) { device in
      row(device.id) {
        if removal?.id == device.id {
          VStack(alignment: .leading, spacing: 6) {
            Text(T("Remove \(device.name)?"))
            if !device.added.isEmpty {
              Text(T("It let in \(device.added.formatted(.list(type: .and)))."))
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
              Button(T("Cancel")) { removal = nil }.buttonStyle(.bordered)
              if !device.added.isEmpty {
                Button(T("Only this one")) { menu.remove(device.id, true); removal = nil }.buttonStyle(.bordered)
              }
              Button(device.added.isEmpty ? T("Remove") : T("Remove all"), role: .destructive) { menu.remove(device.id, false); removal = nil }
                .buttonStyle(.bordered)
            }.controlSize(.small)
          }.fixedSize(horizontal: false, vertical: true) // its whole height, never squeezed over the rows round it
        } else {
          VStack(alignment: .leading, spacing: 2) {
            Text(device.name).lineLimit(1)
            let date = UserDefaults.standard.object(forKey: device.id) as? Date
            Text(menu.watching?.id == device.id ? T("Streaming now") : date.map(\.lastConnected) ?? T("Paired"))
              .font(.callout).foregroundStyle(.secondary)
          }
          Spacer()
          if hovered == device.id {
            Button(T("Remove…"), role: .destructive) { removal = device }.buttonStyle(.bordered).controlSize(.small)
          }
        }
      }.padding(.vertical, 4)
    }
  }
}

/// A small notice in the screen's top-right corner that never becomes key or
/// active, ignores the mouse, floats over full-screen apps and games, and
/// fades out by itself after a few seconds.
@MainActor final class Toast {
  private final class Panel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
  }
  private var panel: Panel?
  private var hiding: DispatchWorkItem?

  func show(_ text: String, seconds: Double = 8) {
    hide()
    let host = NSHostingView(
      rootView: Text(text)
        .font(.system(size: 13, weight: .medium)).monospacedDigit()
        .padding(.horizontal, 14).padding(.vertical, 9)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        .fixedSize())
    let size = host.fittingSize
    guard let screen = NSScreen.main else { return }
    let frame = screen.visibleFrame
    let panel = Panel(
      contentRect: NSRect(
        x: frame.maxX - size.width - 16, y: frame.maxY - size.height - 12,
        width: size.width, height: size.height),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    panel.contentView = host
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = true
    panel.ignoresMouseEvents = true
    panel.hidesOnDeactivate = false
    panel.level = .statusBar
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
    panel.orderFrontRegardless()
    self.panel = panel
    let hiding = DispatchWorkItem { [weak self] in self?.hide() }
    self.hiding = hiding
    DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: hiding)
  }

  func hide() {
    hiding?.cancel()
    hiding = nil
    panel?.orderOut(nil)
    panel = nil
  }
}
