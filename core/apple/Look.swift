import SwiftUI

// The colours and type of every Apple app.
extension Color {
  static let abyss = Color(red: 0x05 / 255, green: 0x0E / 255, blue: 0x26 / 255)
  static let surface = Color(red: 0x0C / 255, green: 0x18 / 255, blue: 0x33 / 255)
  static let raised = Color(red: 0x13 / 255, green: 0x21 / 255, blue: 0x3F / 255)
  static let line = Color(red: 0x22 / 255, green: 0x32 / 255, blue: 0x5A / 255)
  static let mist = Color(red: 0xE6 / 255, green: 0xEE / 255, blue: 0xF7 / 255)
  static let haze = Color(red: 0x93 / 255, green: 0xA3 / 255, blue: 0xC2 / 255)
  // Live and selected only.
  static let flow = Color(red: 0x3E / 255, green: 0xE6 / 255, blue: 0xDA / 255)
  static let amber = Color(red: 0xF5 / 255, green: 0xB9 / 255, blue: 0x4A / 255)
  static let coral = Color(red: 0xFF / 255, green: 0x7A / 255, blue: 0x6B / 255)
  static let overlay = Color.abyss.opacity(0.72)
  static let overlayStrong = Color.surface.opacity(0.92)
  // Text on system backgrounds: the live teal is too pale on light ones.
  static let live = adaptive(light: (0x0B, 0x8C, 0x99), dark: (0x3E, 0xE6, 0xDA))
  static let lostText = adaptive(light: (0xD9, 0x48, 0x38), dark: (0xFF, 0x7A, 0x6B))
  static func adaptive(light: (Int, Int, Int), dark: (Int, Int, Int)) -> Color {
    func rgb(_ c: (Int, Int, Int)) -> (CGFloat, CGFloat, CGFloat) {
      (CGFloat(c.0) / 255, CGFloat(c.1) / 255, CGFloat(c.2) / 255)
    }
    let (l, d) = (rgb(light), rgb(dark))
    #if os(macOS)
    return Color(nsColor: NSColor(name: nil) { appearance in
      let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
      let c = isDark ? d : l
      return NSColor(srgbRed: c.0, green: c.1, blue: c.2, alpha: 1)
    })
    #else
    return Color(uiColor: UIColor { traits in
      let c = traits.userInterfaceStyle == .dark ? d : l
      return UIColor(red: c.0, green: c.1, blue: c.2, alpha: 1)
    })
    #endif
  }
}

// One vocabulary of states everywhere.
enum LinkState {
  case ready, connecting, streaming, adapting, reconnecting, lost, asleep, unreachable
  /// Not checked: no session with it and no answer yet (the local network
  /// wasn't allowed, or a session elsewhere stopped the checks). No word.
  case unknown
  var name: String {
    switch self {
    case .ready: T("Ready")
    case .connecting: T("Connecting")
    case .streaming: T("Streaming")
    case .adapting: T("Adapting")
    case .reconnecting: T("Reconnecting")
    case .lost: T("Lost")
    case .asleep: T("Asleep")
    case .unreachable: T("Unreachable")
    case .unknown: ""
    }
  }
  // For text on dark overlays (the stream HUD).
  var color: Color { self == .streaming ? .flow : self == .lost ? .coral : .haze }
  // For text on system backgrounds (lists, forms, menus).
  var tint: Color { self == .streaming || self == .connecting ? .live : self == .lost ? .lostText : .secondary }
  var sweepPeriod: Double? {
    switch self {
    case .connecting: 1.6
    case .streaming: 2.8
    case .adapting: 4.5
    default: nil
    }
  }
}

struct FlowMark: View {
  var state: LinkState
  var height: CGFloat = 18
  @Environment(\.accessibilityReduceMotion) private var still

  var body: some View {
    Group {
      if !still && (state == .reconnecting || (height >= FlowFrame.sheenMinimum && state.sweepPeriod != nil)) {
        TimelineView(.animation(minimumInterval: 1 / 30)) { tick in
          FlowFrame(state: state, height: height, time: tick.date.timeIntervalSinceReferenceDate)
        }
      } else {
        FlowFrame(state: state, height: height, time: nil)
      }
    }
    .accessibilityLabel(state.name)
  }
}

struct FlowFrame: View {
  static let sheenMinimum: CGFloat = 14
  let state: LinkState
  let height: CGFloat
  let time: TimeInterval?
  @Environment(\.colorScheme) private var scheme

  private static let gradient = LinearGradient(stops: [
    .init(color: Color(red: 0x1B / 255, green: 0xB8 / 255, blue: 0xC6 / 255), location: 0),
    .init(color: .flow, location: 0.55),
    .init(color: Color(red: 0x8C / 255, green: 0xF8 / 255, blue: 0xEF / 255), location: 1)
  ], startPoint: .bottomLeading, endPoint: .topTrailing)

  /// How far through its sweep the sheen is, 0 to 1 (1: done until the next).
  static func sweep(_ time: TimeInterval, _ period: Double) -> Double {
    let t = time.truncatingRemainder(dividingBy: period)
    return UnitCurve.easeInOut.value(at: min(1, t / (0.65 * period)))
  }

  private var liveFill: AnyShapeStyle {
    if scheme == .light { return AnyShapeStyle(Color(red: 0x0B / 255, green: 0x8C / 255, blue: 0x99 / 255)) }
    if height < Self.sheenMinimum { return AnyShapeStyle(Color.flow) }
    return AnyShapeStyle(Self.gradient)
  }

  var body: some View {
    Group {
      switch state {
      case .ready, .asleep, .unreachable, .unknown:
        FlowShape().fill(scheme == .light ? Color(red: 0x5B / 255, green: 0x6B / 255, blue: 0x8A / 255) : .haze)
          .opacity(state == .ready ? 1 : 0.5)
      case .lost:
        FlowShape().fill(Color.coral)
      case .reconnecting:
        if let time {
          ZStack {
            ForEach(0..<4) { i in
              let phase = (time - Double(i) * 0.15) * 2 * .pi / 1.6
              FlowShape(waves: i..<(i + 1)).fill(Color.mist)
                .opacity(0.575 - 0.325 * cos(phase))
            }
          }
        } else {
          FlowShape().fill(Color.mist)
        }
      case .connecting, .streaming, .adapting:
        Rectangle().fill(state == .adapting ? AnyShapeStyle(Color.amber) : liveFill)
          .overlay(alignment: .leading) {
            // Between sweeps there is no sheen at all, so the mark is drawn
            // exactly as when still (the same layers, the same pixels).
            if let time, height >= FlowFrame.sheenMinimum, let period = state.sweepPeriod,
               case let progress = FlowFrame.sweep(time, period), progress < 1 {
              // flow-mark-animated.svg: skew about the top edge of the viewBox.
              LinearGradient(colors: [.white.opacity(0), .white.opacity(0.75), .white.opacity(0)],
                startPoint: .leading, endPoint: .trailing)
                .frame(width: height * 12 / 30, height: height)
                .transformEffect(CGAffineTransform(a: 1, b: 0, c: -tan(24 * .pi / 180), d: 1, tx: 0, ty: 0))
                .offset(x: (-16 + 70 * progress) * height / 30)
            }
          }
          .mask {
            if state == .adapting {
              ZStack {
                FlowShape(waves: 0..<3)
                FlowShape(waves: 3..<4).opacity(0.35)
              }
            } else {
              FlowShape()
            }
          }
      }
    }
    .frame(width: height * 4 / 3, height: height)
  }
}

extension Font {
  #if os(macOS)
  static let screenTitle = system(size: 22, weight: .semibold), copy = system(size: 13)
  static let secondaryText = system(size: 12), note = secondaryText, qualityDetail = copy
  #elseif os(iOS)
  static let screenTitle = system(size: 28, weight: .bold), copy = system(size: 17)
  static let secondaryText = system(size: 15), note = system(size: 13), qualityDetail = secondaryText
  #else
  static let screenTitle = title, copy = body, secondaryText = subheadline, note = footnote
  #endif
}

enum LaminarButton: ButtonStyle {
  case primary, secondary, text
  #if os(macOS)
  static let height: CGFloat = 32
  #else
  static let height: CGFloat = 44
  #endif
  @ViewBuilder func makeBody(configuration c: Configuration) -> some View {
    c.label.font(Font.copy.weight(self == .text ? .regular : .medium))
      .foregroundStyle(c.role == .destructive ? Color.coral : self == .primary ? .abyss : self == .text ? .haze : .mist)
      .padding(.horizontal, self == .text ? 0 : 16).frame(height: Self.height).contentShape(Rectangle())
      .background(self == .primary ? Color.mist : self == .secondary ? .raised : .clear, in: RoundedRectangle(cornerRadius: 12))
      .opacity(c.isPressed ? 0.75 : 1)
  }
}

extension Date {
  /// When a device was last connected.
  var lastConnected: String {
    let days = Calendar.current.dateComponents([.day], from: Calendar.current.startOfDay(for: self),
                                               to: Calendar.current.startOfDay(for: .now)).day ?? 7
    let time = formatted(date: .omitted, time: .shortened)
    if days == 0 { return T("Last connected today, \(time)") }
    if days == 1 { return T("Last connected yesterday, \(time)") }
    return T("Last connected \(days < 7 ? formatted(.dateTime.weekday(.wide)) : formatted(date: .abbreviated, time: .omitted)), \(time)")
  }
}

// The user cap is advertised during session setup.
// One knob for quality. Automatic always aims for the lowest bitrate that
// looks right and never fills the link; a limit caps it (cellular, metered).
enum Bandwidth {
  static let limits = [50, 30, 20, 10, 5, 2]
  // 0 is Automatic: the rate controller finds the link.
  static let standard = 0
  static func label(_ mbps: Int) -> String { mbps == 0 ? T("Automatic") : T("Up to \(mbps) Mb/s") }
}

// Remote desktop size. 0 matches the viewer's window or screen.
enum Resolution {
  static let sizes = [2560, 1920, 1280]
  static func height(_ width: Int) -> Int { width == 2560 ? 1440 : width == 1920 ? 1080 : width * 5 / 8 }
  static func label(_ width: Int) -> String {
    width == 0 ? T("Match window") : "\(width) × \(height(width))"
  }
}

#if os(iOS) || (os(macOS) && VIEWER)
// Pairing code in boxes (4·4). Submits as soon as the last digit is in.
struct CodeBoxes: View {
  @Binding var code: String
  let length: Int
  var failed = false
  @Environment(\.accessibilityReduceMotion) private var still
  let submit: (String) -> Void
  @FocusState private var focused: Bool
  static func digits(_ input: String, length: Int) -> String {
    String(input.filter { $0.isASCII && $0.isNumber }.prefix(length))
  }
  var body: some View {
    ZStack {
      TextField(T("Pairing code"), text: Binding(get: { code }, set: { input in
        let next = Self.digits(input, length: length)
        guard next != code else { return }
        code = next
        if next.count == length { submit(next) }
      }))
        #if os(iOS)
        .keyboardType(.numberPad).textContentType(.oneTimeCode)
        #else
        .textFieldStyle(.plain)
        #endif
        .focused($focused).opacity(0.01)
      HStack(spacing: 6) {
        ForEach(0..<length, id: \.self) { i in
          let chars = Array(code)
          Text(i < chars.count ? String(chars[i]) : "")
            .font(.system(size: 24, weight: .medium, design: .monospaced)).foregroundStyle(.primary)
            .frame(maxWidth: 36).frame(height: 46)
            .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10)
              .strokeBorder(failed ? AnyShapeStyle(Color.lostText) : i == chars.count && focused
                ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.separator), lineWidth: i == chars.count && focused ? 2 : 1))
          if i == length / 2 - 1 { Spacer().frame(width: 8) }
        }
      }.allowsHitTesting(false).accessibilityHidden(true)
    }.onAppear { focused = true }
    .onChange(of: failed, initial: true) { if failed { code = ""; focused = true } }
    .keyframeAnimator(initialValue: CGFloat.zero, trigger: failed) { [still] boxes, x in
      boxes.offset(x: still || !failed ? 0 : x)
    } keyframes: { _ in
      LinearKeyframe(-7, duration: 0.06)
      LinearKeyframe(7, duration: 0.12)
      LinearKeyframe(0, duration: 0.06)
    }
    #if os(iOS)
    .sensoryFeedback(.error, trigger: failed) { _, new in new }
    #endif
  }
}
#endif

struct Expiry: View {
  let until: Date
  var short = false
  var body: some View {
    TimelineView(.periodic(from: .now, by: 1)) { tick in
      let seconds = max(0, Int(ceil(until.timeIntervalSince(tick.date))))
      let left = String(format: "%d:%02d", seconds / 60, seconds % 60)
      Text(seconds == 0 ? T("Code expired") : short ? T("Expires in \(left)") : T("Code expires in \(left)"))
        .font(.note.monospacedDigit()).foregroundStyle(.secondary)
    }
  }
}

#if os(macOS)
/// A new device that shows a code and waits for it to be typed on this Mac
/// (live_desk_list, and `requests` in the share status).
struct AskRequest: Codable, Identifiable, Equatable {
  var id: UInt32 = 0
  var name = "", address = "", via = ""
  var seconds: UInt32 = 0
  /// The code typed for it just before was wrong.
  var again = false
}
/// A device that a paired one let in (live_desk_news).
struct LetIn: Codable, Equatable {
  var name = "", by = ""
}

/// Type the new device's four digits here. It never takes the keyboard by
/// itself: someone may be typing in another app, or asleep on a password, so
/// it takes a click into the field, and Return or the button to send.
struct AskCard: View {
  let request: AskRequest
  /// Seconds before a code is taken again, after wrong ones.
  let wait: UInt32
  let type: (String) -> Void
  let decline: () -> Void
  @State var code = ""
  /// About a device that asks for the 8 digits a computer used to show.
  static let tooOld = T("A device with an older Laminar wants to pair. Update Laminar there, then try again.")
  private var ready: Bool { code.count == 4 && wait == 0 }
  private func send() {
    guard ready else { return }
    type(code)
    code = ""
  }
  var body: some View {
    VStack(spacing: 8) {
      Text(T("\(request.name) wants to use this Mac")).fontWeight(.semibold)
      Text(request.again ? T("That code didn’t match. Type the new one on its screen.")
        : T("Type the 4 digits on its screen."))
        .font(.callout).foregroundStyle(request.again ? AnyShapeStyle(Color.lostText) : AnyShapeStyle(.secondary))
        .fixedSize(horizontal: false, vertical: true)
      TextField(T("Code"), text: Binding(get: { code }, set: { code = String($0.filter { $0.isASCII && $0.isNumber }.prefix(4)) }),
                prompt: Text("0000"))
        .labelsHidden().textFieldStyle(.roundedBorder).multilineTextAlignment(.center)
        .font(.system(size: 28, weight: .medium, design: .monospaced)).frame(width: 130)
        .onSubmit(send)
      HStack {
        Button(T("Decline"), action: decline).buttonStyle(.bordered)
        Button(wait > 0 ? T("Wait \(wait) s") : T("Pair"), action: send).buttonStyle(.borderedProminent).disabled(!ready)
      }
      Text("\(request.address) · \(request.via == "tailscale" ? T("Tailscale") : T("This network"))")
        .font(.footnote).foregroundStyle(.secondary)
    }.multilineTextAlignment(.center).frame(maxWidth: .infinity)
  }
}

/// Which devices a paired one let in. It stays until someone here has seen it.
struct LetInCard: View {
  let news: [LetIn]
  let seen: () -> Void
  var body: some View {
    VStack(spacing: 8) {
      ForEach(Array(news.enumerated()), id: \.offset) { _, one in
        Text(T("\(one.by) let \(one.name) use this Mac.")).fixedSize(horizontal: false, vertical: true)
      }
      Text(T("If that wasn’t you, remove it under Paired devices.")).font(.callout).foregroundStyle(.secondary)
      Button(T("OK"), action: seen).buttonStyle(.bordered)
    }.multilineTextAlignment(.center).frame(maxWidth: .infinity)
  }
}
#endif
