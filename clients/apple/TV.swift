import GameController
import SwiftUI

// Apple TV shell. A tile picker on the focus engine, pairing with an on-screen
// keypad that submits on the last digit, and the quick menu over the stream.
// Pairings, discovery, the session and the renderer are the shared app's.

// Focus lifts a tile 1.1× and brightens it. No teal ring: teal means live.
struct TVTileStyle: ButtonStyle {
  func makeBody(configuration: Configuration) -> some View { Tile(configuration: configuration) }
  private struct Tile: View {
    let configuration: Configuration
    @Environment(\.isFocused) private var focused
    var body: some View {
      configuration.label
        .frame(width: 400, height: 250)
        .background(focused ? Color.line : Color.raised, in: RoundedRectangle(cornerRadius: 28))
        .scaleEffect(configuration.isPressed ? 1.04 : focused ? 1.1 : 1)
        .shadow(color: .black.opacity(focused ? 0.55 : 0), radius: 30, y: 18)
        .animation(.easeOut(duration: 0.16), value: focused)
    }
  }
}

// Rows of tiles. A lazy grid leaves out those below the screen's edge, and
// then the focus can't go to them.
struct TVTiles: Layout {
  private let gap: CGFloat = 56
  private let tile = CGSize(width: 400, height: 250)
  private func columns(_ width: CGFloat?) -> Int { max(1, Int(((width ?? 1740) + gap) / (tile.width + gap))) }
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let n = columns(proposal.width), rows = (subviews.count + n - 1) / n
    return CGSize(width: proposal.width ?? CGFloat(n) * (tile.width + gap) - gap,
                  height: max(0, CGFloat(rows) * (tile.height + gap) - gap))
  }
  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    let n = columns(bounds.width)
    for (i, view) in subviews.enumerated() {
      let x = bounds.minX + CGFloat(i % n) * (tile.width + gap)
      let y = bounds.minY + CGFloat(i / n) * (tile.height + gap)
      let last = (i + 1) % n == 0 || i + 1 == subviews.count
      view.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(width: last ? bounds.maxX - x : tile.width, height: tile.height))
    }
  }
}

// Catch up and down even in the empty part of a row. Only the button scales.
private extension View {
  func focusArea() -> some View {
    frame(maxWidth: .infinity, alignment: .leading).focusSection()
  }
}

// Keypad keys and More's rows: focus is a Mist fill with Abyss text.
struct TVKeyStyle: ButtonStyle {
  static let row = TVKeyStyle(width: nil, height: 80, leading: true)
  var width: CGFloat? = 150
  var height: CGFloat = 96
  var leading = false
  func makeBody(configuration: Configuration) -> some View {
    Key(configuration: configuration, width: width, height: height, leading: leading)
  }
  private struct Key: View {
    let configuration: Configuration
    let width: CGFloat?
    let height: CGFloat
    let leading: Bool
    @Environment(\.isFocused) private var focused
    var body: some View {
      configuration.label
        .multilineTextAlignment(leading ? .leading : .center)
        .padding(.horizontal, leading ? 32 : 0)
        .frame(maxWidth: width ?? .infinity, alignment: leading ? .leading : .center)
        .frame(width: width, height: height)
        .foregroundStyle(focused ? Color.abyss : configuration.role == .destructive ? Color.coral : Color.mist)
        .background(focused ? Color.mist : Color.raised.opacity(leading ? 0 : 1), in: RoundedRectangle(cornerRadius: 18))
        .scaleEffect(configuration.isPressed ? 0.96 : focused ? 1.04 : 1)
        .animation(.easeOut(duration: 0.12), value: focused)
    }
  }
}

/// A button that only listens: nothing of its own to see.
struct TVBareStyle: ButtonStyle {
  func makeBody(configuration: Configuration) -> some View { configuration.label }
}

struct TVHome: View {
  @ObservedObject var computers: Computers
  @ObservedObject var link: Link
  let connect: (Computer, String, ConnectionChoice) -> Void
  @State private var pairing: Computer?
  @State private var editing: Computer?
  @State private var removal: Computer?
  @State private var testing = false
  @State private var history: Computer?
  @State private var inviting = false
  /// The computers before a phone added more.
  @State private var known: Set<String> = []
  /// The tile or key focus comes back to when a page closes.
  @FocusState private var focus: String?
  #if FIXTURE
  @State private var made = ""  // A pairing page with made-up data.
  private var paged: Bool { testing || inviting || history != nil || pairing != nil || !made.isEmpty }
  #else
  private var paged: Bool { testing || inviting || history != nil || pairing != nil }
  #endif
  /// Closes the page that's open, back to where it was opened.
  private func close() {
    let added = inviting ? computers.rows.first { $0.paired && !known.contains($0.id) }?.id : nil
    let from = testing ? "controllers" : inviting ? added ?? "scan" : history?.id ?? pairing?.id
    (testing, inviting, history, pairing) = (false, false, nil, nil)
    #if FIXTURE
    made = ""
    #endif
    // Once the home can take focus again. The system may put it on the first
    // tile a moment later, above all when the tiles have moved.
    Task {
      for _ in 0..<8 {
        try? await Task.sleep(for: .milliseconds(50))
        if focus != from { focus = from }
      }
    }
  }
  // Drawn over the home here: in a system cover (tvOS 27) Back closes the
  // cover itself and never reaches the page.
  @ViewBuilder private var page: some View {
    if testing {
      TVControllers(close: close)
    } else if inviting {
      TVPhone(computers: computers, close: close)
    } else if let history {
      TVSessions(title: history.title, reader: history.history, close: close)
    } else if let pairing {
      TVPairing(computer: pairing, computers: computers, link: link, connect: { connect(pairing, $0, pairing.defaults) }, close: close)
        .id(pairing.id)
    }
    #if FIXTURE
    if !made.isEmpty {
      TVPairingPreview(mode: made, close: close)
    }
    #endif
  }
  private var busy: Bool { link.status == T("Connecting…") || link.status == T("Removing…") }

  private func state(_ computer: Computer) -> LinkState {
    if link.selected?.id == computer.id && (link.active || busy || link.waking != nil) { return link.linkState }
    return computers.availability(computer)
  }
  private func subline(_ computer: Computer, _ state: LinkState) -> String {
    if !computer.paired { return T("Select to pair") }
    if state == .unreachable, let date = computer.lastConnected {
      return T("Unreachable · seen \(date.formatted(.relative(presentation: .numeric, unitsStyle: .narrow)))")
    }
    if state == .unknown, let date = computer.lastConnected {
      return T("Seen \(date.formatted(.relative(presentation: .numeric, unitsStyle: .narrow)))")
    }
    let ms = state == .ready ? computers.probeMS[computer.destination] : nil
    return state.name + (ms.map { " · " + T("\($0) ms") } ?? "")
  }
  // A paired computer connects at once with its own saved options.
  private func choose(_ computer: Computer) {
    if link.waking != nil { link.stopWaking(); return }
    link.status = ""
    link.busyElsewhere = false
    link.mustPair = false
    link.forgotten = false
    if computer.paired { connect(computer, "", computer.defaults) } else { pairing = computer }
  }
  private func tile(_ computer: Computer) -> some View {
    let st = state(computer)
    return Button { choose(computer) } label: {
      VStack(spacing: 14) {
        DeviceIcon(computer: computer, state: st, size: 60).padding(.bottom, 6)
        Text(computer.title).font(.system(size: 31, weight: .semibold)).lineLimit(1)
        Text(subline(computer, st)).font(.system(size: 23))
          .foregroundStyle(computer.paired && (st == .streaming || st == .connecting) ? Color.flow : Color.haze).lineLimit(1)
      }.padding(.horizontal, 24)
        .opacity(st == .unreachable || st == .asleep ? 0.55 : 1)
    }
    .buttonStyle(TVTileStyle()).focused($focus, equals: computer.id)
    .contextMenu {
      if let saved = computers.saved.first(where: { $0.id == computer.id }) {
        Button(T("Edit \(saved.title)")) { editing = saved }
        Button(T("Sessions")) { history = saved }
        Divider()
        Button(T("Remove \(saved.title)"), role: .destructive) { removal = saved }
      }
    }
  }
  private func addTile(_ title: String, _ icon: String, _ act: @escaping () -> Void) -> some View {
    Button(action: act) {
      VStack(spacing: 18) {
        Image(systemName: icon).font(.system(size: 50, weight: .light))
        Text(title).font(.system(size: 29, weight: .medium))
      }.foregroundStyle(Color.haze)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(RoundedRectangle(cornerRadius: 28).strokeBorder(Color.line, style: StrokeStyle(lineWidth: 3, dash: [12, 10])))
    }.buttonStyle(TVTileStyle())
  }
  private func section(_ title: String, _ rows: [Computer], add: Bool = false, scanning: Bool = false) -> some View {
    VStack(alignment: .leading, spacing: 30) {
      HStack(spacing: 16) {
        Text(title).font(.system(size: 29, weight: .semibold)).foregroundStyle(Color.haze)
        if scanning { FlowMark(state: .reconnecting, height: 20) }
      }
      TVTiles {
        ForEach(rows) { tile($0).focusArea() }
        if add {
          addTile(T("Add with your phone"), "qrcode") { known = Set(computers.saved.map(\.id)); inviting = true }.focused($focus, equals: "scan").focusArea()
          addTile(T("Add by address"), "plus") { editing = Computer(id: "", address: "") }.focusArea()
        }
      }
    }
  }
  var body: some View {
    let rows = computers.rows
    let paired = rows.filter(\.paired)
    let nearby = rows.filter { !$0.paired }
    ScrollView {
      VStack(alignment: .leading, spacing: 64) {
        HStack(spacing: 24) {
          FlowMark(state: .ready, height: 44)
          Text(T("Computers")).font(.system(size: 57, weight: .bold))
          Spacer()
          Button(T("Controllers")) { testing = true }
            .buttonStyle(TVKeyStyle(width: 300, height: 76)).font(.system(size: 29, weight: .medium))
            .focused($focus, equals: "controllers")
        }.focusSection() // Up from any tile gets there, not only from one below the key.
        if rows.isEmpty {
          VStack(alignment: .leading, spacing: 14) {
            Text(T("No computers yet")).font(.system(size: 38, weight: .semibold))
            Text(T("Open Laminar on a computer on this network, or add one by its address."))
              .font(.system(size: 29)).foregroundStyle(Color.haze)
          }
        }
        if !link.status.isEmpty && !busy && pairing == nil {
          Text(link.waking != nil ? link.status + " " + T("Press again to stop.") : link.status).font(.system(size: 29))
            .foregroundStyle(link.waking != nil ? Color.haze : Color.coral)
        }
        // Busy with no session showing: the offer lives here.
        if link.busyElsewhere && !link.active && !busy && pairing == nil {
          Text(link.busyText).font(.system(size: 29)).foregroundStyle(Color.coral)
            .fixedSize(horizontal: false, vertical: true)
          Button(link.lostAction) { link.lostChosen() }
            .buttonStyle(TVKeyStyle(width: 380, height: 90)).font(.system(size: 29, weight: .medium)).focusArea()
        }
        // Forgotten: offer pairing here; never start it.
        if link.forgotten && !link.active && !busy && pairing == nil {
          Text(link.forgottenText).font(.system(size: 29)).foregroundStyle(Color.coral)
            .fixedSize(horizontal: false, vertical: true)
          Button(link.lostAction) { link.lostChosen() }
            .buttonStyle(TVKeyStyle(width: 380, height: 90)).font(.system(size: 29, weight: .medium)).focusArea()
        }
        if computers.local == .notAsked {
          Button { computers.scan() } label: { Label(T("Scan for computers"), systemImage: "dot.radiowaves.left.and.right") }
            .buttonStyle(TVKeyStyle(width: 460, height: 90)).font(.system(size: 29, weight: .medium)).focusArea()
        } else if !computers.notice.isEmpty {
          Text(computers.notice).font(.system(size: 29)).foregroundStyle(Color.haze).fixedSize(horizontal: false, vertical: true)
          if computers.local == .denied {
            Button(T("Open Settings")) { if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) } }
              .buttonStyle(TVKeyStyle(width: 380, height: 90)).font(.system(size: 29, weight: .medium)).focusArea()
          }
        }
        section(paired.isEmpty ? T("Pair a computer") : T("Paired"), paired, add: true)
        if !nearby.isEmpty || computers.scanning {
          section(T("On this network"), nearby, scanning: computers.scanning)
        }
        // An Apple TV has no browser to open it in.
        Text(T("Privacy policy: \(privacyPolicy)")).font(.system(size: 23)).foregroundStyle(Color.haze)
      }
      .padding(.horizontal, 90).padding(.vertical, 70)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
    .scrollClipDisabled()
    .disabled(busy || link.active || paged)
    .opacity(paged ? 0 : 1)
    .foregroundStyle(Color.mist)
    .background(Color.abyss.ignoresSafeArea())
    .overlay { page }
    .sheet(item: $editing) { computer in
      ComputerEditor(draft: computer, existing: computers.saved,
        forget: computer.id.isEmpty ? nil : { editing = nil; removal = computer }
      ) { result in
        computers.save(result)
        editing = nil
        // A new address goes straight to its code.
        if !result.paired { pairing = result }
      }
    }
    .confirmationDialog(T("Remove \(removal?.title ?? "")?"),
      isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
      titleVisibility: .visible, presenting: removal
    ) { computer in
      Button(T("Remove"), role: .destructive) { link.forget(computer.id) { computers.forget(computer) } }
    } message: { computer in
      Text(T("You’ll have to pair again to connect."))
    }
    .modifier(SteamFocus(enabled: !testing))
    .onAppear { link.pauseControllers(true) }
    .onDisappear { computers.stop() }
    #if FIXTURE
    .task {
      guard CommandLine.arguments.contains("--pair-screen"), link.address == "127.0.0.1:49785",
            !link.code.isEmpty else { return }
      let trial = Computer(id: link.address, address: link.address, name: "Laminar Trial")
      computers.save(trial)
      do { try await Task.sleep(for: .seconds(3)) } catch { return }
      pairing = trial
    }
    #endif
    .onChange(of: link.pairRequest?.id) {
      guard let computer = link.pairRequest else { return }
      link.pairRequest = nil
      pairing = computer
    }
    .task(id: link.active) {
      if link.active {
        computers.stop(keepRows: true)
        if pairing != nil {
          // Let the mark finish its sweep on the pair screen, then open the stream.
          do { try await Task.sleep(for: .milliseconds(700)) } catch { return }
          pairing = nil
        }
        link.finishingPair = false
      } else if !link.desired && argument("--connect") == nil {
        #if FIXTURE
        if let mode = argument("--tv-preview") { preview(mode) }
        #else
        computers.start()
        #endif
        // Back on the computer connected to last, after a session and at
        // launch, not the first tile.
        let last = computers.rows.filter { $0.paired && $0.lastConnected != nil }
          .max { $0.lastConnected! < $1.lastConnected! }?.id
        for _ in 0..<8 {
          do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
          if let last, focus != last, !paged { focus = last }
        }
      }
    }
  }
  #if FIXTURE
  private func preview(_ mode: String) {
    guard mode != "empty" else { return }
    if mode == "busy" || mode == "forgotten" { link.selected = computers.saved.first }
    if mode == "busy" { link.busyElsewhere = true }
    if mode == "forgotten" { link.forgotten = true }
    if mode == "controllers" { testing = true }
    if mode.hasPrefix("ask") || mode.hasPrefix("scan") { made = mode }
    if mode.hasPrefix("sessions") {
      history = computers.saved.first { $0.id == (mode == "sessions" ? "studio" : "desk") }
      if let peer = history?.historyPeer, CommandLine.arguments.contains("--focus-history") {
        HistoryReader.open[peer] = HistoryReader(folder: viewerDirectory.appendingPathComponent("focus"), peer: peer)
      }
    }
    if mode == "pair" { pairing = Computer(id: "office", address: "127.0.0.1:9", name: "Office PC") }
    if mode == "add" { editing = Computer(id: "", address: "") }
    if mode == "edit" { editing = computers.saved.first { $0.id == "studio" } }
    if mode == "forget" { removal = computers.saved.first { $0.id == "studio" } }
  }
  #endif
}

/// One field per invocation. Only tvOS's full-screen editor takes focus.
private struct TVTextEntry: UIViewRepresentable {
  let finish: (String?) -> Void

  final class Field: UITextField, UITextFieldDelegate {
    var finish: ((String?) -> Void)?
    override var canBecomeFocused: Bool { false }

    override func didMoveToWindow() {
      super.didMoveToWindow()
      guard window != nil else { return }
      DispatchQueue.main.async { [weak self] in
        guard let self, window != nil, finish != nil else { return }
        if !becomeFirstResponder() { end(nil) }
      }
    }
    func textFieldDidEndEditing(_ textField: UITextField, reason: UITextField.DidEndEditingReason) {
      end(reason == .committed ? textField.text : nil)
    }
    private func end(_ text: String?) {
      let done = finish
      finish = nil
      done?(text)
    }
  }
  func makeUIView(context: Context) -> Field {
    let field = Field()
    field.placeholder = T("Type, or hold the microphone button to dictate")
    field.returnKeyType = .done
    field.delegate = field
    field.finish = finish
    return field
  }
  func updateUIView(_ field: Field, context: Context) {}
  static func dismantleUIView(_ field: Field, coordinator: ()) {
    field.finish = nil
    field.resignFirstResponder()
  }
}

// The stream fills the screen. Play/Pause on the Siri Remote, or View and Menu
// together on any controller, opens the quick menu in the middle: a swipe, the
// clickpad's edges, a stick or the D-pad light a spot, Select or A takes it, Back
// or B closes, and so do 8 s with no press. Menu, View and B alone go to the
// game, and the remote's Back is Escape on the computer.
struct SessionView: View {
  @ObservedObject var link: Link
  @StateObject private var menu = QuickMenu(scale: 2.6)
  @ObservedObject private var prompt: LockedLink
  init(link: Link) {
    self.link = link
    prompt = link.lockedScreens
  }
  @State private var canAnswer = false
  private func refreshPrompt() {
    canAnswer = link.hostAsks && link.selected?.windows == true && LockedAccess.available(link.selected, prompt: true)
    if !canAnswer && !answerHere { prompt.stop() }
  }
  @Environment(\.scenePhase) private var phase
  /// More, which the ring's Laminar opens.
  @State private var more = false
  @State private var stats = false
  @State private var typing = false
  @State private var toast: String?
  @State private var touched = Date()
  // Focus left More's buttons for a menu of its own (Bandwidth, Frame rate).
  @State private var inMenu = false
  private var own: OwnBar { link.own }
  @FocusState private var focus: String?
  private let screen = CGSize(width: 1920, height: 1080)

  private var summary: String {
    let rtt = link.stats.rtt > 0 ? T("\(decimals(link.stats.rtt, 0)) ms") : "–"
    let fps = link.stats.fps > 0 ? decimals(link.stats.fps, 0) : "–"
    return "\(rtt) · \(link.streamHeight)p\(fps) · " + T("\(decimals(link.stats.kbps / 1000, 1)) Mb/s")
  }
  private var open: Bool { menu.shown || more || typing || prompt.open }
  private var answerHere: Bool { link.retryAsking && link.signedOut && link.lost }
  private var connected: Bool { link.active && !link.lost && !link.suspended && link.reconnecting == nil }
  private enum Hold { case none, ring, page }
  private var hold: Hold {
    if more || typing || prompt.open || canAnswer || link.lost || phase != .active { return .page }
    return menu.shown ? .ring : .none
  }
  private func openMenu() {
    touched = Date()
    toast = nil
    menu.act = act
    menu.own = own
    menu.open(at: CGPoint(x: screen.width / 2, y: screen.height / 2), in: screen, scale: 2.6)
    Task { focus = "ring" }
  }
  private func close() {
    menu.close()
    more = false
  }
  private func face(_ id: String) -> SpotFace {
    guard let spot = RingSpot(rawValue: id) else {
      return SpotFace(title: own.shortcut(id)?.title(pc: link.remoteWindows) ?? "", icon: "")
    }
    return SpotFace(title: link.remoteMac ? spot.mac ?? spot.title : spot.title, icon: spot.icon)
  }
  private func act(_ id: String) {
    switch RingSpot(rawValue: id) {
    case .laminar:
      touched = Date()
      inMenu = false
      more = true
    case .type: typing = connected
    case .search:
      link.press(spot: id)
      // What is searched for has to be typed.
      if GCKeyboard.coalesced == nil { typing = connected }
    case nil: if let s = own.shortcut(id) { link.combo(s.keys) }
    default: link.press(spot: id)
    }
  }
  /// A controller's stick points straight at a spot. The system makes moves of
  /// focus from it too, which count only while no stick is out.
  private var stick: (Float, Float)? {
    for c in GCController.controllers() {
      guard let s = c.extendedGamepad?.leftThumbstick else { continue }
      if hypot(s.xAxis.value, s.yAxis.value) > 0.3 { return (s.xAxis.value, -s.yAxis.value) }
    }
    return nil
  }
  /// The ring, with one button over the screen that hears the remote.
  private var ringView: some View {
    ZStack {
      RingView(menu: menu, screen: screen, health: link.health, audio: link.audio, face: face)
      if menu.shown {
        Button { menu.choose() } label: { Color.clear.contentShape(Rectangle()) }
          .buttonStyle(TVBareStyle())
          .focused($focus, equals: "ring")
          .onMoveCommand { way in
            touched = Date()
            guard stick == nil else { return }
            switch way {
            case .left: menu.arrow(-1, 0)
            case .right: menu.arrow(1, 0)
            case .up: menu.arrow(0, -1)
            case .down: menu.arrow(0, 1)
            @unknown default: break
            }
          }
          .accessibilityLabel(menu.ring.lit >= 0 ? face(menu.spots[Int(menu.ring.lit)]).title : T("Close"))
          .task {
            var steam = SteamRing()
            while !Task.isCancelled {
              if let (x, y) = stick { touched = Date(); menu.stick(x, y) }
              if let state = SteamPad.shared.state, let act = steam.sample(state, at: CACurrentMediaTime()) {
                touched = Date()
                switch act {
                case .point(let x, let y): menu.stick(x, y)
                case .move(.left): menu.arrow(-1, 0)
                case .move(.right): menu.arrow(1, 0)
                case .move(.up): menu.arrow(0, -1)
                case .move(.down): menu.arrow(0, 1)
                case .choose: menu.choose()
                case .close: close()
                }
              }
              try? await Task.sleep(for: .milliseconds(8))
            }
          }
      }
    }.frame(width: screen.width, height: screen.height)
  }
  private var moreView: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 18) {
        FlowMark(state: link.linkState, height: 36)
        VStack(alignment: .leading, spacing: 4) {
          Text(link.hostName).font(.system(size: 31, weight: .semibold))
          Text(summary).font(.system(size: 21, design: .monospaced)).foregroundStyle(Color.haze)
        }
      }.padding(.horizontal, 32).padding(.bottom, 24)
      Button { touched = Date(); link.setSoundHere(!link.audio.listen) } label: {
        Label(link.audio.listen ? T("Sound on") : T("Sound off"), systemImage: link.audio.listen ? "speaker.wave.2.fill" : "speaker.slash.fill")
      }.focused($focus, equals: "sound")
        // Up from the first row is the short way to the last one, and back.
        .onMoveCommand { if $0 == .up { focus = "end" } }
      Button {} label: { Label(T("Delete"), systemImage: "delete.left") }
        .buttonStyle(TVHoldStyle { down in
          touched = down ? .distantFuture : Date()
          link.hold(42, down: down)
        })
        .focused($focus, equals: "delete")
      Menu {
        ForEach([Bandwidth.standard] + Bandwidth.limits, id: \.self) { mbps in
          Button { link.setLimit(mbps) } label: {
            if mbps == link.limit { Label(Bandwidth.label(mbps), systemImage: "checkmark") } else { Text(Bandwidth.label(mbps)) }
          }
        }
      } label: {
        Label(T("Bandwidth") + " · " + (link.limit == 0 ? T("Automatic") : T("\(link.limit) Mb/s")), systemImage: "slider.horizontal.3")
      }.focused($focus, equals: "quality")
      Menu {
        ForEach([0, 60, 120], id: \.self) { hz in
          Button { link.selectRate(hz) } label: {
            let name = hz == 0 ? T("Automatic") : T("\(hz) fps")
            if hz == link.gameHz { Label(name, systemImage: "checkmark") } else { Text(name) }
          }
        }
      } label: {
        Label(T("Frame rate") + " · " + (link.gameHz == 0 ? T("Automatic") : T("\(link.gameHz) fps")), systemImage: "gauge.with.dots.needle.67percent")
      }.focused($focus, equals: "rate")
      Button { touched = Date(); stats.toggle() } label: {
        Label(stats ? T("Hide stats") : T("Show stats"), systemImage: "chart.xyaxis.line")
      }.focused($focus, equals: "stats")
      Button(role: .destructive) { link.disconnect() } label: { Label(T("End session"), systemImage: "xmark") }
        .focused($focus, equals: "end")
        .onMoveCommand { if $0 == .down { focus = "sound" } }
      Text(T("Press, hold, and release to right-click. Press and slide to drag."))
        .font(.system(size: 21)).foregroundStyle(Color.haze)
        .frame(maxWidth: .infinity).padding(.top, 8)
    }
    .font(.system(size: 29, weight: .medium))
    .buttonStyle(TVKeyStyle.row)
    .padding(.top, 40).padding([.horizontal, .bottom], 24)
    .frame(width: 640)
    .modifier(RingGlass(shape: RoundedRectangle(cornerRadius: 42, style: .continuous), plain: UIAccessibility.isReduceTransparencyEnabled))
    .foregroundStyle(Color.mist)
    .environment(\.colorScheme, .dark)
    .onAppear { Task { focus = "end" } }  // defaultFocus isn't followed here.
  }
  /// Sends text as typed keys, a line break as Return.
  static func send(_ text: String, to link: Link) {
    for c in text.utf16 { link.key(c == 10 ? 13 : c) }
    #if FIXTURE
    if CommandLine.arguments.contains("--tv-typing"), let picture = link.surface {
      picture.accessibilityValue = (picture.accessibilityValue ?? "") + text
    }
    #endif
  }
  var body: some View {
    ZStack {
      Display(link: link).id(link.revision)
        .ignoresSafeArea()
        .disabled(open || link.lost)
        .focused($focus, equals: "picture")
      #if FIXTURE && targetEnvironment(simulator)
      if CommandLine.arguments.contains("--ui-stream") { ExampleDesktop().ignoresSafeArea().allowsHitTesting(false) }
      #endif
      // The numbers, when asked for, and by themselves while the link is very poor.
      if stats || (!more && link.health == 0 && link.active && !link.lost && link.reconnecting == nil) {
        HStack(spacing: 14) {
          FlowMark(state: link.linkState, height: 20)
          Text(summary).font(.system(size: 23, design: .monospaced)).foregroundStyle(Color.mist)
        }
          .padding(.horizontal, 22).padding(.vertical, 12)
          .background(Color.overlay, in: Capsule())
          .padding(50).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
          .allowsHitTesting(false)
      }
      if link.reconnecting != nil && !link.lost {
        Color.black.opacity(0.45).ignoresSafeArea().allowsHitTesting(false)
        TimelineView(.periodic(from: .now, by: 1)) { _ in
          let n = Int(Date().timeIntervalSince(link.reconnecting ?? Date()))
          HStack(spacing: 18) {
            if link.retryAsking { FlowFrame(state: .reconnecting, height: 28, time: nil) }
            else { FlowMark(state: .reconnecting, height: 28) }
            Text(link.retryAsking ? link.permissionNotice(.retrying) : T("Reconnecting to \(link.hostName)… \(n) s")).font(.system(size: 29))
          }.padding(.horizontal, 34).padding(.vertical, 20)
            .background(Color.overlayStrong, in: Capsule()).foregroundStyle(Color.mist)
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
      }
      if link.lost && !prompt.open {
        VStack(spacing: 24) {
          FlowMark(state: .lost, height: 64)
          Text(link.lostTitle)
            .font(.system(size: 48, weight: .bold))
          Text(answerHere ? prompt.says : link.lostNote)
            .font(.system(size: 29)).foregroundStyle(Color.haze).multilineTextAlignment(.center).frame(maxWidth: 900)
          HStack(spacing: 40) {
            Button(answerHere ? T("Answer here") : link.lostAction) {
              if answerHere { link.answerPrompt() } else { link.lostChosen() }
            }.focused($focus, equals: "reconnect")
            Button(T("Back to computers")) { link.disconnect() }
          }.buttonStyle(TVKeyStyle(width: 380, height: 90)).font(.system(size: 29, weight: .medium)).padding(.top, 20)
        }.padding(80).background(Color.overlayStrong, in: RoundedRectangle(cornerRadius: 40))
          .foregroundStyle(Color.mist).frame(maxWidth: .infinity, maxHeight: .infinity)
          .onAppear { Task { focus = "reconnect" } }
      }
      let notice = link.hostAsks ? (canAnswer ? nil : link.permissionNotice(.connected)) : link.adminFront ? link.adminNotice : nil
      if let toast = connected ? (notice ?? toast) : toast {
        Text(toast).multilineTextAlignment(.center).font(.system(size: 29, weight: .medium)).foregroundStyle(Color.mist)
          .padding(.horizontal, 34).padding(.vertical, 18).background(Color.overlayStrong, in: Capsule())
          .padding(70).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
          .allowsHitTesting(false).transition(.opacity)
          .task {
            try? await Task.sleep(for: .seconds(5))
            #if FIXTURE
            if CommandLine.arguments.contains("--tv-hint") { return }
            #endif
            if !Task.isCancelled { self.toast = nil }
          }
      }
      if !link.lost {
        ringView.ignoresSafeArea()
        if more { moreView.transition(.opacity.combined(with: .scale(scale: 0.96))) }
        if typing && connected {
          TVTextEntry { text in
            typing = false
            if connected, let text, !text.isEmpty { Self.send(text, to: link) }
          }.frame(width: 0, height: 0).clipped()
        }
      }
      if connected && canAnswer || answerHere, let computer = link.selected {
        if prompt.open {
          VStack(spacing: 24) {
            Label(T("\(computer.title)’s real permission prompt"), systemImage: "shield.fill")
            if let image = prompt.picture {
              let number = prompt.number
              Image(decorative: image, scale: 1).resizable().scaledToFit()
                .task(id: number) { prompt.shown(number) }
            } else { ProgressView() }
            HStack(spacing: 40) {
              Button(T("Close")) { prompt.stop() }.focused($focus, equals: "closePrompt")
              Button(T("No")) { prompt.answer(false) }.disabled(!prompt.ready)
              Button(T("Yes")) { prompt.answer(true) }.disabled(!prompt.ready)
            }.buttonStyle(TVKeyStyle(width: 260, height: 80))
          }.font(.system(size: 29, weight: .medium)).padding(60)
            .frame(maxWidth: .infinity, maxHeight: .infinity).background(Color.abyss.ignoresSafeArea())
            .onAppear { focus = "closePrompt" }
        } else if !open && !answerHere {
          HStack(spacing: 32) {
            Text(prompt.says.isEmpty ? link.permissionNotice(.allowed) : prompt.says)
            Button(T("Answer here")) { prompt.show(computer, at: link.answered, locked: true, prompt: true) }
              .buttonStyle(TVKeyStyle(width: 300, height: 80)).focused($focus, equals: "answer")
          }.font(.system(size: 29)).padding(28).background(Color.overlayStrong, in: Capsule())
            .onAppear { focus = "answer" }
        }
      }
    }
    .animation(.easeOut(duration: 0.14), value: more)
    .animation(.easeOut(duration: 0.2), value: toast)
    // Back and B close the menu. Without it they never leave the
    // stream: the remote's Back is Escape there (Remote.swift), B the game's.
    .onChange(of: link.hostAsks, initial: true) { refreshPrompt() }
    .onReceive(NotificationCenter.default.publisher(for: Session.savedPairing).receive(on: RunLoop.main)) { _ in refreshPrompt() }
    .onExitCommand {
      if prompt.open { prompt.stop(); return }
      if typing { return }
      if open { close(); return }
      if link.lost { link.disconnect() }
    }
    .onPlayPauseCommand {
      if prompt.open { return }
      if typing { return }
      if open { close() } else if !link.lost { openMenu() }
    }
    .onChange(of: focus) { old, new in
      touched = Date()
      inMenu = more && new == nil && old != nil
    }
    // Closes after 8 s with no press, not while a list is open.
    .task {
      while !Task.isCancelled {
        try? await Task.sleep(for: .milliseconds(500))
        if open && !inMenu && !typing && Date().timeIntervalSince(touched) > 8 { close() }
      }
    }
    .modifier(SteamFocus(enabled: more || typing || canAnswer || link.lost))
    .onChange(of: hold, initial: true) { _, hold in
      link.pauseControllers(hold != .none, ring: hold == .ring)
    }
    .onChange(of: open) {
      link.controlsOpen = open
      link.surface?.cancelInput()
      if open { link.mouseButtonsUp() }
      if !open && !link.lost { focus = "picture" }
      if !open && answerHere { focus = "reconnect" }
    }
    .onDisappear { prompt.stop(); link.controlsOpen = false }
    .onChange(of: connected) { if !connected { prompt.stop(); typing = false } else { refreshPrompt() } }
    .onChange(of: link.lost) { if link.lost { close() } else if !open { focus = "picture" } }
    .onReceive(NotificationCenter.default.publisher(for: .init("PadBar"))) { _ in
      if !link.lost && !open { openMenu() }
    }
    .task(id: link.active) {
      guard link.active else { return }
      try? await Task.sleep(for: .seconds(1))
      #if FIXTURE
      // Only its own picture has it.
      if argument("--ui-stream") != nil && !CommandLine.arguments.contains("--tv-hint") { return }
      #endif
      if !Task.isCancelled && !open {
        if link.retryAsking { return }
        toast = GCController.controllers().contains { $0.extendedGamepad != nil }
          ? T("Press View and Menu together for the menu") : T("Press Play/Pause for the menu")
      }
    }
    #if FIXTURE
    .task {
      if CommandLine.arguments.contains("--tv-more") { openMenu(); act("laminar"); menu.close(); touched = .distantFuture }
      if let n = argument("--tv-ring").flatMap({ Int32($0) }) {
        openMenu()
        for _ in 0..<n { menu.turn(1) }
        touched = .distantFuture
      }
      if CommandLine.arguments.contains("--tv-bar-test") {
        // As View and Menu together would: the menu comes up, then closes by
        // itself 8 s later.
        try? await Task.sleep(for: .seconds(3))
        NotificationCenter.default.post(name: .init("PadBar"), object: nil)
      }
      if let words = argument("--tv-type") {
        try? await Task.sleep(for: .seconds(4))
        Self.send(words, to: link)
      }
      if CommandLine.arguments.contains("--tv-typing") { typing = true }
      guard CommandLine.arguments.contains("--pair-screen"), link.address == "127.0.0.1:49785" else { return }
      do {
        try await Task.sleep(for: .seconds(2))
        link.surface?.testTrackpad()
        try await Task.sleep(for: .seconds(24))
      } catch { return }
      link.disconnect()
    }
    #endif
  }
}
