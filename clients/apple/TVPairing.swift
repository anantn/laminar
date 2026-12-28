#if FIXTURE
import CoreImage.CIFilterBuiltins
#endif
import SwiftUI

// Pairing without typing on the TV (docs/pairing.md): the TV shows four digits
// to type on the computer, and a QR code that a paired phone scans. These views
// only draw; what they show comes from the shared pairing.

/// "Code expires in 2:41", counting down.
private struct TimeLeft: View {
  let until: Date
  var body: some View {
    TimelineView(.periodic(from: .now, by: 1)) { now in
      let left = max(0, Int(until.timeIntervalSince(now.date).rounded(.up)))
      Text(left > 0 ? T("Code expires in \(String(format: "%d:%02d", left / 60, left % 60))") : T("Code expired"))
        .monospacedDigit()
    }
  }
}

/// What the TV shows while it waits to be let in.
struct TVAsking: Equatable {
  /// The four digits, empty while the computer is being reached.
  var code = ""
  var until: Date?
  /// Why it didn't work. The code is gone then.
  var problem = ""
  /// The last code was typed wrong, and this one is new.
  var wrong = false
  /// The QR code, empty where there is none.
  var qr = Squares()
  /// A phone that has scanned it and hasn't answered yet.
  var phone = ""
}
/// One computer picked: its code to type there, and the QR code beside it.
struct TVAsk: View {
  let name: String
  let asking: TVAsking
  var connected = false
  let again: () -> Void
  let close: () -> Void
  @FocusState private var focus: String?
  @State var ssh = false

  private var digits: some View {
    HStack(spacing: 26) {
      ForEach(0..<4, id: \.self) { i in
        let chars = Array(asking.code)
        Text(i < chars.count ? String(chars[i]) : " ")
          .font(.system(size: 120, weight: .semibold, design: .monospaced))
          .frame(width: 150, height: 190)
          .background(Color.raised, in: RoundedRectangle(cornerRadius: 24))
      }
    }
    .accessibilityElement(children: .ignore)
    .accessibilityLabel(T("Code \(asking.code.map(String.init).joined(separator: " "))"))
  }
  var body: some View {
    HStack(alignment: .center, spacing: 110) {
      VStack(alignment: .leading, spacing: 34) {
        Text(connected ? T("Connected to \(name)") : T("Pair with \(name)")).font(.system(size: 57, weight: .bold)).lineLimit(2)
        if asking.problem.isEmpty {
          Text(asking.code.isEmpty ? T("Connecting to \(name)…")
            : asking.wrong ? T("That code didn’t match. Type this new code.")
            : T("Type this code in Laminar on \(name)."))
            .font(.system(size: 31)).foregroundStyle(asking.wrong ? Color.coral : Color.haze)
            .fixedSize(horizontal: false, vertical: true)
          digits
          Group { if let until = asking.until { TimeLeft(until: until) } else { Text(" ") } }
            .font(.system(size: 25)).foregroundStyle(Color.haze)
        } else {
          Text(asking.problem).font(.system(size: 31)).foregroundStyle(Color.coral)
            .fixedSize(horizontal: false, vertical: true)
        }
        HStack(spacing: 30) {
          if !asking.problem.isEmpty {
            Button(T("Try again"), action: again).focused($focus, equals: "again")
          }
          if !asking.code.isEmpty {
            Button(OverSSH.title) { ssh.toggle() }.focused($focus, equals: "ssh")
          }
          Button(T("Cancel"), action: close).focused($focus, equals: "cancel")
        }
        .buttonStyle(TVKeyStyle(width: 330, height: 84)).font(.system(size: 29, weight: .medium)).padding(.top, 14)
        if ssh && !asking.code.isEmpty {
          VStack(alignment: .leading, spacing: 10) {
            Text(OverSSH.note).foregroundStyle(Color.haze)
            ForEach(OverSSH.commands(asking.code), id: \.on) { on, run in
              HStack(alignment: .firstTextBaseline) {
                Text(on).foregroundStyle(Color.haze).frame(width: 130, alignment: .leading)
                Text(run).font(.system(size: 23, design: .monospaced)).fixedSize(horizontal: false, vertical: true)
              }
            }
          }.font(.system(size: 25))
        }
      }.frame(maxWidth: 1160, alignment: .leading)
      if asking.qr.side > 0 && asking.problem.isEmpty {
        VStack(spacing: 30) {
          QRCode(squares: asking.qr, size: 460)
          Text(asking.phone.isEmpty ? T("Or scan this QR code in Laminar on a phone that’s already paired with the computer.")
            : T("Tap Allow on \(asking.phone)."))
            .font(.system(size: 27)).foregroundStyle(Color.haze).multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
        }.frame(width: 480)
      }
    }
    .padding(90)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
    .foregroundStyle(Color.mist)
    .background(Color.abyss.ignoresSafeArea())
    .onAppear { Task { focus = asking.problem.isEmpty ? "cancel" : "again" } }
    .onChange(of: asking.problem.isEmpty) { focus = asking.problem.isEmpty ? "cancel" : "again" }
    .onExitCommand(perform: close)
  }
}

/// No computer picked: a paired phone adds all of its own at once.
struct TVScan: View {
  let asking: TVAsking
  /// Set once a phone is done.
  let added: Admitted?
  let again: () -> Void
  let close: () -> Void
  @FocusState private var focus: String?
  private func step(_ n: Int, _ text: String) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: 24) {
      Text("\(n)").font(.system(size: 31, weight: .semibold, design: .monospaced)).foregroundStyle(Color.haze)
      Text(text).font(.system(size: 31)).fixedSize(horizontal: false, vertical: true)
    }
  }
  var body: some View {
    HStack(alignment: .center, spacing: 120) {
      if added == nil && asking.problem.isEmpty { QRCode(squares: asking.qr, size: 620) }
      VStack(alignment: .leading, spacing: 34) {
        if let added {
          let n = added.names.count
          Text(added.title)
            .font(.system(size: 57, weight: .bold))
          if n > 0 {
            Text(T("\(added.by) added \(added.names.formatted(.list(type: .and)))."))
              .font(.system(size: 31)).foregroundStyle(Color.haze).fixedSize(horizontal: false, vertical: true)
          }
          ForEach(added.failed, id: \.name) { one in
            Text("\(one.name): \(one.why)").font(.system(size: 27)).foregroundStyle(Color.coral)
              .fixedSize(horizontal: false, vertical: true)
          }
        } else {
          Text(T("Pair with your phone")).font(.system(size: 57, weight: .bold))
          if asking.problem.isEmpty {
            step(1, T("Open Laminar on a phone that’s already paired with your computers."))
            step(2, T("Tap Scan a new device’s code and point your phone at the QR code."))
            step(3, asking.phone.isEmpty ? T("Tap Allow.") : T("Now tap Allow on \(asking.phone)."))
            Group { if let until = asking.until { TimeLeft(until: until) } else { Text(" ") } }
              .font(.system(size: 25)).foregroundStyle(Color.haze)
          } else {
            Text(asking.problem).font(.system(size: 31)).foregroundStyle(Color.coral)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
        HStack(spacing: 30) {
          if added == nil && !asking.problem.isEmpty {
            Button(T("Try again"), action: again).focused($focus, equals: "again")
          }
          Button(added == nil ? T("Cancel") : T("Done"), action: close).focused($focus, equals: "close")
        }
        .buttonStyle(TVKeyStyle(width: 330, height: 84)).font(.system(size: 29, weight: .medium)).padding(.top, 14)
      }.frame(maxWidth: 940, alignment: .leading)
    }
    .padding(90)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
    .foregroundStyle(Color.mist)
    .background(Color.abyss.ignoresSafeArea())
    .onAppear { Task { focus = "close" } }
    .onChange(of: asking.problem) { focus = asking.problem.isEmpty ? "close" : "again" }
    .onExitCommand(perform: close)
  }
}

/// Add with your phone, from the home page.
struct TVPhone: View {
  let computers: Computers
  let close: () -> Void
  @StateObject private var invite = Inviting()
  private var asking: TVAsking {
    TVAsking(until: invite.until,
             problem: invite.failed ? T("Couldn’t start pairing. Check the TV’s network and try again.")
               : invite.over ? T("Code expired") : "",
             qr: invite.squares, phone: invite.phone)
  }
  var body: some View {
    TVScan(asking: asking, added: invite.added, again: { invite.start(computers) }, close: close)
      .onAppear { invite.start(computers) }
      .onDisappear { invite.stop() }
  }
}

/// Pairing with one computer: the TV shows a code to type there.
struct TVPairing: View {
  let computer: Computer
  let computers: Computers
  @ObservedObject var link: Link
  /// Connects with newCode, which makes the TV show one.
  let connect: (String) -> Void
  let close: () -> Void
  @State private var asking = TVAsking()
  @State private var codes = 0
  @Environment(\.scenePhase) private var phase
  /// A phone can let this TV in instead, on every computer it can reach.
  @StateObject private var invite = Inviting()
  private var shown: TVAsking {
    var a = asking
    (a.qr, a.phone) = (invite.squares, invite.phone)
    return a
  }

  private func ask() {
    codes = 0
    asking = TVAsking()
    link.status = ""
    connect(newCode)
    invite.start(computers)
  }
  private func stop() {
    invite.stop()
    link.disconnect()
  }
  var body: some View {
    Group {
      if let added = invite.added {
        TVScan(asking: TVAsking(), added: added, again: {}, close: close)
      } else {
        TVAsk(name: computer.title, asking: shown, connected: link.active, again: ask,
              close: { stop(); close() })
      }
    }
    .onAppear {
      #if FIXTURE
      // The trial host has a code of its own (emulate.sh).
      if CommandLine.arguments.contains("--pair-screen"), computer.address == "127.0.0.1:49785", let pin = argument("--code") {
        connect(pin)
        return
      }
      #endif
      ask()
    }
    .onDisappear { invite.stop() }
    // The phone was quicker than the code: that computer no longer needs one.
    .onChange(of: invite.added) { if invite.added != nil { stop() } }
    .onChange(of: link.active) { if link.active { invite.stop() } }
    .onChange(of: phase) { if phase == .background { codes = 0 } }
    .onChange(of: link.shownCode) {
      guard let code = link.shownCode else {
        if link.status == T("Connecting…") { asking = TVAsking() }
        return
      }
      codes += 1
      asking = TVAsking(code: code, until: Date().addingTimeInterval(180), wrong: codes > 1)
    }
    .onChange(of: link.status) {
      guard !link.active, !link.status.isEmpty, link.status != T("Connecting…") else { return }
      invite.stop()
      asking = TVAsking(problem: link.status)
    }
  }
}

#if FIXTURE
/// Made-up data for the pages. `--tv-preview ask|ask-ssh|ask-wait|ask-wrong|ask-failed|
/// scan|scan-phone|scan-done`; Try again starts over.
struct TVPairingPreview: View {
  let mode: String
  let close: () -> Void
  @State private var shown: TVAsking?
  static let qr: Squares = {
    let filter = CIFilter.qrCodeGenerator()
    filter.message = Data(("LAMINAR1:" + String(repeating: "Zk3vT9qLw7", count: 10)).utf8)
    filter.correctionLevel = "M"
    guard let out = filter.outputImage, let image = CIContext().createCGImage(out, from: out.extent) else { return Squares() }
    // The filter leaves an edge of one square.
    let n = image.width
    var grey = [UInt8](repeating: 255, count: n * n)
    CGContext(data: &grey, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n, space: CGColorSpaceCreateDeviceGray(),
              bitmapInfo: 0)?.draw(image, in: CGRect(x: 0, y: 0, width: n, height: n))
    return Squares(side: n - 2, dark: (1..<n - 1).flatMap { y in (1..<n - 1).map { grey[y * n + $0] < 128 ? 1 : 0 } })
  }()
  private var fresh: TVAsking {
    var a = TVAsking(code: "4827", until: Date().addingTimeInterval(180), qr: Self.qr)
    switch mode {
    case "ask-wait": (a.code, a.until) = ("", nil)
    case "ask-wrong": (a.code, a.wrong) = ("0361", true)
    case "scan-phone": a.phone = "Sam’s Duo"
    default: break
    }
    return a
  }
  private var start: TVAsking {
    guard mode == "ask-failed" else { return fresh }
    return TVAsking(problem: T("The codes didn’t match. If you typed them correctly, someone may be intercepting the connection."))
  }
  var body: some View {
    let asking = shown ?? start
    Group {
      if mode.hasPrefix("scan") {
        TVScan(asking: asking, added: mode != "scan-done" ? nil : Admitted(by: "Sam’s Duo", names: ["Workshop", "Office PC"],
                 failed: [.init(name: "Living room", why: T("Can’t reach this computer."))]),
               again: { shown = fresh }, close: close)
      } else {
        TVAsk(name: "Workshop", asking: asking, again: { shown = fresh }, close: close, ssh: mode == "ask-ssh")
      }
    }.onAppear { shown = start }
  }
}
#endif
