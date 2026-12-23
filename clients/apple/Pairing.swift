import SwiftUI

// Pairing with a code or a QR code on the new device (docs/pairing.md). This
// file has what every Apple viewer shares: this device's name, the pairings
// that a paired device brings, and the pages of the Mac and the phones. The
// TV's pages are in TVPairing.swift.

/// live_open's code for "this device shows one".
let newCode = "new"

/// What the computers call this device: on their pairing card and in their
/// list. iOS and tvOS only say "iPhone" or "Apple TV", so it can be set.
var viewerName: String {
  let own = UserDefaults.standard.string(forKey: "deviceName")?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
  return own.isEmpty ? deviceName : String(own.prefix(60))
}
private var deviceName: String {
  #if os(macOS)
  Foundation.Host.current().localizedName ?? T("Mac")
  #else
  UIDevice.current.name
  #endif
}

extension Computers {
  private struct Granted: Decodable {
    struct One: Decodable { let name: String, addresses: [String], saved: Data }
    let added: [One]
  }
  /// Keeps the pairings that a phone brought (live_invite_poll's answer 2) and
  /// returns the names of the computers that are ready now.
  func add(granted: Data) -> [String] {
    guard let all = try? JSONDecoder().decode(Granted.self, from: granted) else { return [] }
    return all.added.compactMap { one in
      guard let first = one.addresses.first, let pin = Session.savedID(one.saved) else { return nil }
      // The one in the list already: the same key, or an address nothing was paired at.
      let ends = one.addresses.map(Computer.endpoint)
      var computer = saved.first { $0.pinID == pin }
        ?? saved.first { $0.pinID == nil && $0.rendezvous.isEmpty && ends.contains(Computer.endpoint($0.address)) }
        ?? Computer(id: saved.contains { $0.id == Computer.endpoint(first) } ? "lan-" + pin : Computer.endpoint(first), address: first)
      guard Session.store(computer.id, one.saved) else { return nil }
      computer.name = one.name
      computer.pinID = pin
      var worked = computer.worked ?? []
      for a in one.addresses where Computer.endpoint(a) != Computer.endpoint(computer.address)
        && !worked.map(Computer.endpoint).contains(Computer.endpoint(a)) { worked.append(a) }
      computer.worked = worked.isEmpty ? nil : Array(worked.suffix(4))
      save(computer)
      return computer.title
    }
  }
}

/// A QR code's squares, row by row, 1 for dark.
struct Squares: Equatable {
  var side = 0
  var dark: [UInt8] = []
}
#if UI_TEST || FIXTURE
import CoreImage
extension Squares {
  /// A code that says nothing, for pictures.
  static var example: Squares {
    let made = CIFilter(name: "CIQRCodeGenerator", parameters: ["inputMessage": Data("LAMINAR:EXAMPLE ".utf8) + Data((0..<60).map { 65 + $0 % 26 })])!.outputImage!
    let side = Int(made.extent.width)
    var px = [UInt8](repeating: 0, count: side * side)
    CIContext().render(made, toBitmap: &px, rowBytes: side, bounds: made.extent, format: .L8, colorSpace: nil)
    let inside = (1..<side - 1).flatMap { y in (1..<side - 1).map { px[y * side + $0] < 128 ? UInt8(1) : 0 } }
    return Squares(side: side - 2, dark: inside)
  }
}
#endif

/// Dark on white whatever the screen is set to, with the quiet edge of four
/// squares that scanners need.
struct QRCode: View {
  let squares: Squares
  let size: CGFloat
  var body: some View {
    Canvas { context, _ in
      guard squares.side > 0 else { return }
      // Whole points, so every square is as wide as the next.
      let step = (size / CGFloat(squares.side + 8)).rounded(.down)
      let edge = ((size - step * CGFloat(squares.side)) / 2).rounded(.down)
      var path = Path()
      for (i, dark) in squares.dark.enumerated() where dark != 0 {
        path.addRect(CGRect(x: edge + CGFloat(i % squares.side) * step, y: edge + CGFloat(i / squares.side) * step,
                            width: step, height: step))
      }
      context.fill(path, with: .color(.black), style: FillStyle(antialiased: false))
    }
    .frame(width: size, height: size)
    .background(.white, in: RoundedRectangle(cornerRadius: 20))
    .accessibilityElement().accessibilityLabel(T("QR code for a paired phone"))
  }
}

/// What a phone did after someone tapped Allow on it.
struct Admitted: Equatable {
  struct Failed: Equatable { let name, why: String }
  var by = ""
  var names: [String] = []
  /// Computers it couldn't add, each with the reason.
  var failed: [Failed] = []
  var title: String {
    names.isEmpty ? T("No computer was added") : names.count == 1 ? T("\(names[0]) is ready")
      : N(names.count, "1 computer is ready", "\(names.count) computers are ready")
  }
}

/// The QR code and the wait for a phone to scan it. This device listens only
/// between start and stop, while the code is on screen.
@MainActor final class Inviting: ObservableObject {
  @Published private(set) var squares = Squares()
  @Published private(set) var until: Date?
  /// A phone that is looking at it.
  @Published private(set) var phone = ""
  @Published private(set) var added: Admitted?
  /// Out of time, or the phone said no.
  @Published private(set) var over = false
  /// There is no network to listen on.
  @Published private(set) var failed = false
  private var invite: OpaquePointer?
  private var watch: Task<Void, Never>?
  private struct Answer: Decodable {
    struct One: Decodable { let name: String; let why: String? }
    let by: String
    let failed: [One]
  }

  #if UI_TEST
  init(squares: Squares, until: Date?, phone: String = "", added: Admitted? = nil, over: Bool = false) {
    (self.squares, self.until, self.phone, self.added, self.over) = (squares, until, phone, added, over)
  }
  #endif
  init() {}

  func start(_ computers: Computers) {
    #if FIXTURE && os(iOS) && targetEnvironment(simulator)
    if let preview = argument("--computers-preview") {
      squares = .example
      until = Date().addingTimeInterval(290)
      if preview == "invited" {
        added = Admitted(by: "Sam’s iPhone", names: ["Workshop", "Office PC"], failed: [.init(name: "Living room", why: T("Not reachable now."))])
      }
      return
    }
    #endif
    #if !UI_TEST
    stop()
    (phone, added, over, failed) = ("", nil, false, false)
    guard let invite = live_invite(viewerName) else { failed = true; return }
    self.invite = invite
    #if FIXTURE
    // For examples/phone, which has no camera.
    var words = [CChar](repeating: 0, count: 4096)
    if live_invite_text(invite, &words, words.count) > 0 { NSLog("qr %@", String(cString: words)) }
    #endif
    var dark = [UInt8](repeating: 0, count: 128 * 128)
    let side = Int(live_invite_squares(invite, &dark, dark.count))
    squares = Squares(side: side, dark: Array(dark.prefix(side * side)))
    until = Date().addingTimeInterval(300)
    watch = Task { [weak self] in
      var text = [CChar](repeating: 0, count: 1 << 16)
      while !Task.isCancelled {
        try? await Task.sleep(for: .milliseconds(250))
        guard let self, let invite = self.invite, !Task.isCancelled else { return }
        switch live_invite_poll(invite, &text, text.count) {
        case 0: if !self.phone.isEmpty { self.phone = "" }
        case 1:
          let name = String(cString: text)
          if name != self.phone { self.phone = name }
        case 2:
          let answer = Data(String(cString: text).utf8)
          let names = computers.add(granted: answer)
          let said = try? JSONDecoder().decode(Answer.self, from: answer)
          self.added = Admitted(by: said?.by ?? "", names: names,
                                failed: said?.failed.map { .init(name: $0.name, why: $0.why ?? "") } ?? [])
          self.stop()
          return
        default:
          self.over = true
          self.stop()
          return
        }
      }
    }
    #endif
  }
  func stop() {
    watch?.cancel()
    watch = nil
    if let invite { live_invite_close(invite) }
    invite = nil
    squares = Squares()
    until = nil
  }
}

#if !os(tvOS)
/// Four digits, large, for typing on the computer.
struct ShownCode: View {
  let code: String
  var body: some View {
    HStack(spacing: 10) {
      ForEach(0..<4, id: \.self) { i in
        let chars = Array(code)
        Text(i < chars.count ? String(chars[i]) : " ")
          .font(.system(size: 44, weight: .semibold, design: .monospaced))
          .frame(width: 58, height: 72)
          .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 14))
      }
    }
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(T("Code \(code.map(String.init).joined(separator: " "))"))
  }
}

/// The code typed over SSH, for a computer that nobody sits at.
struct OverSSHView: View {
  let code: String
  #if os(macOS)
  private let width: CGFloat = 430
  #else
  private let width: CGFloat = 300 // fits every iPhone
  #endif
  @State private var copied = ""
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(OverSSH.note).fixedSize(horizontal: false, vertical: true)
      ForEach(OverSSH.commands(code), id: \.on) { on, run in
        HStack(alignment: .top, spacing: 12) {
          VStack(alignment: .leading, spacing: 2) {
            Text(on).font(.caption).foregroundStyle(.secondary)
            // It may wrap after a slash, not inside --pair. Elsewhere a hyphen that isn't its own would show.
            Text(run.replacing(#/[\/\\]/#) { $0.output + "\u{200B}" }
              .replacing("--pair ", with: "-\u{2060}-\u{2060}pair\u{A0}")).font(.system(.callout, design: .monospaced))
              .accessibilityLabel(run)
              .fixedSize(horizontal: false, vertical: true)
          }.frame(maxWidth: .infinity, alignment: .leading)
          Button { copy(run) } label: {
            Image(systemName: copied == run ? "checkmark" : "doc.on.doc").frame(width: 24, height: 24)
          }.buttonStyle(.borderless).accessibilityLabel(copied == run ? T("Copied") : T("Copy the command for \(on)"))
        }
      }
    }.multilineTextAlignment(.leading).frame(width: width).padding().presentationCompactAdaptation(.popover)
  }
  private func copy(_ run: String) {
    #if os(macOS)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(run, forType: .string)
    #else
    UIPasteboard.general.string = run
    #endif
    copied = run
  }
}

/// A new device adds computers with a paired phone: it shows a QR code.
struct InvitePage: View {
  let computers: Computers
  @StateObject var invite = Inviting()
  @Environment(\.dismiss) private var dismiss
  var body: some View {
    VStack(spacing: 16) {
      if let added = invite.added {
        AdmittedView(added: added)
        Button(T("Done")) { dismiss() }.buttonStyle(.borderedProminent).controlSize(.large).keyboardShortcut(.defaultAction)
      } else {
        VStack(spacing: 6) {
          Text(T("Pair with your phone")).font(.title3.weight(.semibold))
          Text(invite.phone.isEmpty ? T("In Laminar on a paired phone, choose Scan a new device’s code.")
            : T("Now tap Allow on \(invite.phone)."))
            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
        if invite.failed || invite.over {
          Text(invite.failed ? T("This device isn’t on a network.")
            : T("Code expired")).foregroundStyle(Color.lostText)
          Button(T("Try again")) { invite.start(computers) }.buttonStyle(.borderedProminent)
        } else {
          QRCode(squares: invite.squares, size: 260)
          if let until = invite.until { Expiry(until: until) }
        }
        Button(T("Cancel")) { dismiss() }.keyboardShortcut(.cancelAction)
      }
    }
    .multilineTextAlignment(.center).padding(24)
    #if os(macOS)
    .frame(width: 440)
    #else
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    #endif
    .onAppear { invite.start(computers) }
    .onDisappear { invite.stop() }
    .awake()
  }
}

/// "3 computers are ready", and those that aren't with the reason.
struct AdmittedView: View {
  let added: Admitted
  var body: some View {
    let n = added.names.count
    VStack(spacing: 8) {
      Text(added.title)
        .font(.title3.weight(.semibold))
      if n > 0 {
        Text(T("\(added.by) added \(added.names.formatted(.list(type: .and))).")).foregroundStyle(.secondary)
      }
      ForEach(added.failed, id: \.name) { Text("\($0.name): \($0.why)").font(.callout).foregroundStyle(Color.lostText) }
    }.fixedSize(horizontal: false, vertical: true)
  }
}

extension View {
  /// The screen stays on while a code shows: typing it takes a walk to the computer.
  @ViewBuilder func awake() -> some View {
    #if os(iOS)
    onAppear { UIApplication.shared.isIdleTimerDisabled = true }
      .onDisappear { UIApplication.shared.isIdleTimerDisabled = false }
    #else
    self
    #endif
  }
}

/// Pairing with one computer: this device shows a code to type there. The
/// computer's own 8 digits are still taken here, for a computer that is too
/// old for the new way.
struct PairSheet: View {
  let computer: Computer
  @ObservedObject var link: Link
  let address: () -> Void
  let submit: (String) -> Void
  @Environment(\.dismiss) private var dismiss
  @Environment(\.accessibilityReduceMotion) private var still
  @State var code = ""
  @State var until: Date?
  /// The computer shows the code and it is typed here.
  @State var typing = false
  /// Codes shown so far: from the second on, the last one was typed wrong.
  @State var codes = 0
  @State private var notice = ""
  @State private var help = false
  @State private var ssh = false
  @State private var start = Date()
  private var busy: Bool { link.status == T("Connecting…") }
  private var failed: Bool { !busy && !link.status.isEmpty }
  /// Meeting through a rendezvous keeps its own way, with words to compare.
  private var old: Bool { typing || !computer.rendezvous.isEmpty }

  private func ask() {
    codes = 0
    until = nil
    link.status = ""
    if !computer.address.isEmpty { submit(newCode) }
  }
  private func type() {
    if busy { link.disconnect() }
    link.status = ""
    until = nil
    typing = true
    Task { await request() }
  }
  private func close() {
    if busy { link.disconnect() }
    dismiss()
  }
  private func request() async {
    #if !UI_TEST
    notice = T("Requesting a code…")
    notice = await computer.requestCode()
    if notice.isEmpty { until = Date().addingTimeInterval(120) }
    #endif
  }
  var body: some View {
    VStack(spacing: 14) {
      if link.active {
        TimelineView(.animation(minimumInterval: 1 / 30)) { tick in
          let t = max(0, min(1, tick.date.timeIntervalSince(start) / 0.6))
          FlowFrame(state: .streaming, height: 48, time: still ? nil : t * 2.8 * 0.65)
        }.onAppear { start = .now }
        Text(T("Paired with \(computer.title)")).font(.title3.weight(.semibold))
        Text(T("Connecting…")).foregroundStyle(.secondary)
      } else {
        FlowMark(state: busy ? .connecting : .ready, height: 36).padding(.top, 4)
        if old { typed } else { shown }
        buttons
      }
    }.multilineTextAlignment(.center).padding(20)
      #if os(macOS)
      .frame(width: 440, height: 310)
      #else
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .overlay(alignment: .topLeading) {
        if !link.active { Button(T("Cancel"), action: close).padding(16) }
      }
      #endif
      .awake()
      .task {
        #if !UI_TEST
        #if os(iOS) && targetEnvironment(simulator)
        if CommandLine.arguments.contains("-pairSheet") {
          link.shownCode = "4827"
          ssh = CommandLine.arguments.contains("-ssh")
          return
        }
        #if FIXTURE
        if let preview = argument("--computers-preview") {
          switch preview {
          case "pair-typed": (typing, code, until) = (true, "04827", Date().addingTimeInterval(95))
          case "pair-wrong": (typing, link.status) = (true, Link.unreached)
          case "pair-late": link.status = T("Nobody typed the code on the computer in time.")
          case "pair-words": (typing, link.status, link.comparison) = (true, T("Connecting…"), "maple river candle")
          default:
            link.shownCode = "4827"
            if preview == "pair-again" { codes = 1 }
            if preview == "pair-ssh" { ssh = true }
          }
          return
        }
        #endif
        #endif
        if old { await request() } else { ask() }
        #endif
      }
      .onChange(of: link.shownCode) {
        guard link.shownCode != nil else { return }
        codes += 1
        until = Date().addingTimeInterval(180)
      }
      // Too old to ask for a code: it shows its own.
      .onChange(of: link.status) { if !old && link.pairingEnded == 1 && failed { type() } }
  }

  @ViewBuilder private var shown: some View {
    VStack(spacing: 4) {
      Text(T("Pair with \(computer.title)")).font(.title3.weight(.semibold)).lineLimit(2)
      Text(failed ? " " : link.shownCode == nil ? T("Reaching \(computer.title)…")
        : codes > 1 ? T("That code didn’t match. Type this new one.")
        : T("Type this code in Laminar on \(computer.title)."))
        .foregroundStyle(codes > 1 && link.shownCode != nil ? AnyShapeStyle(Color.lostText) : AnyShapeStyle(.secondary))
        .fixedSize(horizontal: false, vertical: true)
    }
    if failed {
      Text(link.status).font(.callout).foregroundStyle(Color.lostText).fixedSize(horizontal: false, vertical: true)
      Button(T("Try again"), action: ask).buttonStyle(.borderedProminent)
    } else {
      ShownCode(code: link.shownCode ?? "").padding(.vertical, 4)
      Group { if let until, link.shownCode != nil { Expiry(until: until) } else { Text(" ") } }.font(.callout)
    }
  }
  @ViewBuilder private var typed: some View {
    VStack(spacing: 4) {
      Text(T("Pair with \(computer.title)")).font(.title3.weight(.semibold)).lineLimit(2)
      Text(T("Type the code shown in Laminar on \(computer.title).")).foregroundStyle(.secondary)
    }
    CodeBoxes(code: $code, length: 8, failed: failed) { if !computer.address.isEmpty { submit($0) } }
      .disabled(busy).onChange(of: code) { if failed && !code.isEmpty { link.status = "" } }
      .padding(.vertical, 4)
    Group {
      if busy {
        Text(computer.rendezvous.isEmpty || link.comparison.isEmpty ? T("Connecting…") : T("Approve on \(computer.title) only if it shows: \(link.comparison)"))
          .foregroundStyle(.secondary)
      } else if failed {
        Text(link.status == Link.unreached
          ? T("That code didn’t work. Check it, or get a new one on \(computer.title).") : link.status)
          .foregroundStyle(Color.lostText)
      } else if let until { Expiry(until: until) }
      else if !notice.isEmpty { Text(notice).foregroundStyle(.secondary) }
      else { Text(" ") }
    }.font(.callout)
  }
  @ViewBuilder private var buttons: some View {
    #if os(macOS)
    HStack {
      HelpLink { help = true }.popover(isPresented: $help) { helpText }.help(T("Where’s the code?"))
      if computer.address.isEmpty { Button(T("Add by address…"), action: address) }
      else if !old { overSSH }
      Spacer()
      Button(T("Cancel"), action: close).keyboardShortcut(.cancelAction)
    }.padding(.top, 8)
    #else
    HStack(spacing: 20) {
      if old { Button(T("Add by address"), action: address) } else { overSSH }
      Button(old ? T("Where’s the code?") : T("Nothing there?")) { help = true }.popover(isPresented: $help) { helpText }
    }.buttonStyle(.borderless).font(.callout)
    #endif
  }
  private var overSSH: some View {
    Button(OverSSH.title) { ssh = true }.disabled(failed || link.shownCode == nil)
      .popover(isPresented: $ssh) { OverSSHView(code: link.shownCode ?? "") }
  }
  private var helpText: some View {
    Text(old
      ? T("In Laminar on that computer. On Linux, in the terminal it runs in, or its log. A code lasts two minutes; pair again for a new one.")
      : T("Open Laminar on that computer. Nobody there? A phone that’s already paired can let this device in: Add computer, then Pair with your phone."))
      .frame(width: 260).padding().presentationCompactAdaptation(.popover)
  }
}
#endif
