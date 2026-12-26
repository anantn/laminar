import CryptoKit
import SwiftUI

// One computer's past and running sessions. The numbers come from the viewer's
// own log (core/live/src/history.rs), read on a queue of its own, so neither
// this page nor a long session costs the stream anything.

struct PastSession: Identifiable, Hashable {
  struct Break: Hashable { var from, to: Double; var why: String }
  /// A codec or colour change, in words.
  struct Change: Hashable { var at: Double; var text: String }
  var id: UInt64
  var start, kept, end: Double
  var bytes: UInt64
  var live: Bool
  var breaks: [Break] = []
  /// How each part of it felt, for the list.
  var marks: [UInt8] = []
  var verdict = HistoryVerdict()
  /// What each side ran on: names and values.
  var viewer: [[String]] = [], host: [[String]] = []
  var changes: [Change] = []
  var length: Double { end - start }
  var range: ClosedRange<Double> { kept...max(kept + 1, end) }
}

/// How a session or a part of it went, in the reader's own words
/// (`live_history_verdict`).
struct HistoryVerdict: Hashable, Codable, Sendable {
  struct Rough: Hashable, Codable, Sendable {
    var from, to: Double
    /// 0 is the worst.
    var rank: Int
    var why: String
  }
  var word = "", line = ""
  var colour = 3
  /// Each value and its name.
  var figures: [[String]] = []
  var rough: [Rough] = []
}

/// Owns the reader. Everything on it runs on `queue`.
final class HistoryReader: @unchecked Sendable {
  /// The folder of every session log, and which computer's to show.
  let folder: URL
  let peer: UInt64
  private let queue = DispatchQueue(label: "laminar.history", qos: .utility)
  private var handle: OpaquePointer?
  private var known: [UInt64: (Double, [UInt8], HistoryVerdict)] = [:]

  private let computer: String?
  init(folder: URL, peer: UInt64, computer: String? = nil) {
    self.computer = computer
    self.folder = folder
    self.peer = peer
  }
  deinit {
    if let handle { live_history_close(handle) }
  }
  private func run<T: Sendable>(_ work: @escaping @Sendable (OpaquePointer) -> T) async -> T? {
    await withCheckedContinuation { done in
      queue.async { [self] in
        if handle == nil { handle = live_history_open(folder.path, peer) }
        done.resume(returning: handle.map(work))
      }
    }
  }
  /// Newest first. Our own tests and tries that never showed anything stay out.
  func sessions() async -> [PastSession] {
    await run { [self] h in
      var all: [PastSession] = []
      for i in 0..<Int(live_history_refresh(h)) {
        var s = HistorySession()
        guard live_history_session(h, i, &s), !s.trial, !s.empty else { continue }
        var past = PastSession(id: s.id, start: Double(s.start), kept: Double(s.kept), end: Double(s.end),
                               bytes: s.bytes, live: s.live)
        Self.about(h, i, &past)
        // A long session's bar barely moves in a minute.
        if let (end, marks, verdict) = known[s.id], past.end - end < 60 {
          (past.marks, past.verdict) = (marks, verdict)
        } else {
          past.marks = Self.read(h, s.id, past.range.lowerBound, past.range.upperBound, 240).map(\.mark)
          past.verdict = Self.verdict(h, s.id, past.range.lowerBound, past.range.upperBound) ?? HistoryVerdict()
          known[s.id] = (past.end, past.marks, past.verdict)
        }
        all.append(past)
      }
      return all.reversed()
    } ?? []
  }
  private static func about(_ h: OpaquePointer, _ i: Int, _ past: inout PastSession) {
    var text = [CChar](repeating: 0, count: live_history_about(h, i, nil, 0) + 1)
    let n = live_history_about(h, i, &text, text.count)
    guard n > 0, let all = try? JSONSerialization.jsonObject(with: Data(text.prefix(n).map { UInt8(bitPattern: $0) })) as? [String: Any]
    else { return }
    past.viewer = all["viewer"] as? [[String]] ?? []
    past.host = all["host"] as? [[String]] ?? []
    past.changes = (all["changes"] as? [[String: Any]] ?? []).compactMap {
      guard let at = $0["at"] as? Double, let text = $0["text"] as? String else { return nil }
      return .init(at: at, text: text)
    }
    past.breaks = (all["breaks"] as? [[String: Any]] ?? []).compactMap {
      guard let from = $0["from"] as? Double, let to = $0["to"] as? Double, let why = $0["why"] as? String else { return nil }
      return .init(from: from, to: to, why: why)
    }
  }
  private static func read(_ h: OpaquePointer, _ id: UInt64, _ from: Double, _ to: Double, _ n: Int) -> [HistoryColumn] {
    var out = [HistoryColumn](repeating: HistoryColumn(), count: n)
    guard live_history_columns(h, id, from, to, &out, n) >= 0 else { return [] }
    return out
  }
  func columns(_ id: UInt64, _ from: Double, _ to: Double, _ n: Int) async -> [HistoryColumn] {
    await run { Self.read($0, id, from, to, n) } ?? []
  }
  private static func verdict(_ h: OpaquePointer, _ id: UInt64, _ from: Double, _ to: Double) -> HistoryVerdict? {
    var text = [CChar](repeating: 0, count: live_history_verdict(h, id, from, to, nil, 0) + 1)
    let n = live_history_verdict(h, id, from, to, &text, text.count)
    return n > 0 && n < text.count ? try? JSONDecoder().decode(HistoryVerdict.self, from: Data(text.prefix(n).map { UInt8(bitPattern: $0) })) : nil
  }
  func verdict(_ id: UInt64, _ from: Double, _ to: Double) async -> HistoryVerdict? {
    await run { Self.verdict($0, id, from, to) } ?? nil
  }
  /// How many of them couldn't be deleted.
  func delete(_ ids: [UInt64]) async -> Int {
    await run { [self] h in
      let failed = ids.filter { live_history_delete(h, $0) <= 0 }.count
      #if os(macOS)
      if failed == 0, let computer, live_history_refresh(h) == 0 { FrameRows.remove(computer, root: folder) }
      #endif
      return failed
    } ?? ids.count
  }
}

// MARK: Getting there from a computer

extension Computer {
  /// Names this computer in the session logs, as `viewer::peer` does. One way,
  /// so a log says neither its name nor its address.
  var historyPeer: UInt64 {
    SHA256.hash(data: Data("laminar history \(pinID ?? id)".utf8)).prefix(8).reduce(0) { $0 << 8 | UInt64($1) }
  }
  @MainActor var history: HistoryReader {
    if let kept = HistoryReader.open[historyPeer] { return kept }
    let new = HistoryReader(folder: viewerDirectory, peer: historyPeer, computer: id)
    HistoryReader.open[historyPeer] = new
    return new
  }
}
extension HistoryReader { @MainActor static var open: [UInt64: HistoryReader] = [:] }

#if !os(tvOS)
struct HistoryOf: Hashable { var id: String }

/// "Sessions" on a computer's page.
struct HistoryRowLink: View {
  let computer: Computer
  let live: Bool
  @State private var last: PastSession?
  var body: some View {
    NavigationLink(value: HistoryOf(id: computer.id)) {
      LabeledContent(T("Sessions")) {
        if live { Text(T("Running now")).foregroundStyle(Color.live) }
        else if let last { Text(HistoryText.last(last.start)) }
        else if let date = computer.lastConnected { Text(HistoryText.last(date.timeIntervalSince1970)) }
      }
    }
    .task(id: live) { last = await computer.history.sessions().first }
  }
}
extension View {
  func historyPages(_ computer: Computer) -> some View {
    navigationDestination(for: HistoryOf.self) { _ in HistoryList(title: computer.title, reader: computer.history) }
      .navigationDestination(for: PastSession.self) { HistoryPage(title: computer.title, session: $0, reader: computer.history) }
  }
}

#endif

// MARK: Words

@MainActor enum HistoryText {
  nonisolated static func length(_ seconds: Double) -> String {
    let s = Int(seconds.rounded())
    if s < 60 { return T("\(s) s") }
    if s < 600 && s % 60 != 0 { return T("\(s / 60) min \(s % 60) s") }
    if s < 3600 { return T("\(s / 60) min") }
    let (h, m) = (s / 3600, s % 3600 / 60)
    return m == 0 ? T("\(h) h") : T("\(h) h \(m) min")
  }
  static func size(_ bytes: Double) -> String {
    switch bytes {
    case ..<1e6: T("\(decimals(bytes / 1e3, 0)) kB")
    case ..<1e7: T("\(decimals(bytes / 1e6, 1)) MB")
    case ..<1e9: T("\(decimals(bytes / 1e6, 0)) MB")
    default: T("\(decimals(bytes / 1e9, 1)) GB")
    }
  }
  static func rate(_ kbps: Double) -> String {
    kbps < 1000 ? T("\(decimals(kbps, 0)) kb/s") : T("\(decimals(kbps / 1000, kbps < 1e4 ? 1 : 0)) Mb/s")
  }
  static func day(_ t: Double) -> String {
    let date = Date(timeIntervalSince1970: t), calendar = Calendar.current
    if calendar.isDateInToday(date) { return T("Today") }
    if calendar.isDateInYesterday(date) { return T("Yesterday") }
    return date.formatted(.dateTime.weekday(.abbreviated).month(.abbreviated).day())
  }
  static func last(_ t: Double) -> String {
    let date = Date(timeIntervalSince1970: t), calendar = Calendar.current
    return calendar.isDateInToday(date) ? T("Last connected today") : calendar.isDateInYesterday(date) ? T("Last connected yesterday") : T("Last connected \(day(t))")
  }
  /// The title and the line under it, for a whole session or a part.
  static func heading(_ s: PastSession, _ part: ClosedRange<Double>?) -> (String, String) {
    let day = s.live ? T("Running now") : day(s.start)
    guard let part else {
      return (day, [s.live ? T("Since \(clock(s.start))") : T("\(clock(s.start)) to \(clock(s.end))"),
                    length(s.length), T("\(size(Double(s.bytes))) used")].joined(separator: " · "))
    }
    let span = part.upperBound - part.lowerBound, time = length(span)
    let date = Date(timeIntervalSince1970: s.start), calendar = Calendar.current
    return (T("\(clock(part.lowerBound, seconds: span < 120)) to \(clock(part.upperBound, seconds: span < 120))"),
            s.live ? T("\(time) of the running session") : calendar.isDateInToday(date) ? T("\(time) of today’s session")
              : calendar.isDateInYesterday(date) ? T("\(time) of yesterday’s session") : T("\(time) of \(day)"))
  }
  static func deleting(_ n: Int) -> String { N(n, "Delete this session?", "Delete all \(n) sessions?") }
  static func dropped(_ s: PastSession) -> String? {
    s.kept > s.start ? T("The start has dropped off. This begins \(day(s.kept)) at \(clock(s.kept)).") : nil
  }
  static func figures(_ v: HistoryVerdict) -> [(String, String)] {
    v.figures.filter { $0.count == 2 }.map { ($0[0], $0[1]) }
  }
  static func codec(_ changes: [PastSession.Change]) -> String {
    let last = changes.last?.text ?? ""
    return changes.count < 2 ? last : changes.count == 2 ? T("Codec changed twice. \(last)")
      : N(changes.count, "Codec changed once. \(last)", "Codec changed \(changes.count) times. \(last)")
  }
  /// What each side ran on, with its average load.
  static func sides(_ s: PastSession, _ title: String, _ total: HistoryColumn) -> [(String, [[String]])] {
    func load(_ cpu: Float, _ gpu: Float, _ app: Float) -> [[String]] {
      guard total.seconds > 0 else { return [] }
      var all: [[String]] = []
      if cpu >= 0 { all.append([T("Processor use"), T("\(decimals(Double(cpu), 0))% on average")]) }
      if gpu >= 0 { all.append([T("Graphics use"), T("\(decimals(Double(gpu), 0))% on average")]) }
      if app >= 0 { all.append(["Laminar", T("\(decimals(Double(app), 0))% of one core")]) }
      return all
    }
    return [(T("\(title), sending"), s.host + load(total.host_cpu, total.host_gpu, total.host_app)),
            (T("This \(deviceWord), showing"), s.viewer + load(total.cpu, total.gpu, total.app))]
  }
  static func clock(_ t: Double, seconds: Bool = false) -> String {
    let date = Date(timeIntervalSince1970: t)
    return seconds ? date.formatted(date: .omitted, time: .standard) : date.formatted(date: .omitted, time: .shortened)
  }
}

extension Color {
  static let stutter = adaptive(light: (0xB7, 0x79, 0x0F), dark: (0xE0, 0xA3, 0x3A))
}

/// Sizes that differ by screen.
enum HistorySize {
  #if os(tvOS)
  static let margin: CGFloat = 80, ribbon: CGFloat = 24, lane: CGFloat = 72, gap: CGFloat = 4, row: CGFloat = 64
  static let head: CGFloat = 36, card: CGFloat = 340, tick: CGFloat = 60
  static let small = Font.system(size: 25), tiny = Font.system(size: 23)
  #else
  static let head: CGFloat = 20, card: CGFloat = 176, tick: CGFloat = 26
  static let small = Font.callout, tiny = Font.caption
  #if os(macOS)
  static let compact = false
  /// In a wide window the page stays under its Back button.
  static let side = Alignment.leading
  #else
  static let side = Alignment.center
  @MainActor static var compact: Bool { UIDevice.current.userInterfaceIdiom == .phone }
  #endif
  @MainActor static var margin: CGFloat { compact ? 16 : 24 }
  @MainActor static var ribbon: CGFloat { compact ? 14 : 16 }
  @MainActor static var lane: CGFloat { compact ? 40 : 46 }
  @MainActor static var gap: CGFloat { compact ? 8 : 10 }
  @MainActor static var row: CGFloat { compact ? 44 : 34 }
  #endif
}

// MARK: One computer's sessions

#if !os(tvOS)
/// The list on a page of its own, as on iPhone.
struct HistoryList: View {
  let title: String
  let reader: HistoryReader
  /// Snapshots set these; the app reads them.
  var initial: [PastSession]? = nil
  @State private var opened: PastSession?
  var body: some View {
    HistoryListBody(title: title, reader: reader, initial: initial) { opened = $0 }
      .navigationTitle(T("Sessions"))
      #if os(macOS)
      .modifier(BackInLine())
      #endif
      .navigationDestination(item: $opened) { HistoryPage(title: title, session: $0, reader: reader) }
  }
}

/// The list without a title, for a page that has its own.
struct HistoryListBody: View {
  let title: String
  let reader: HistoryReader
  var initial: [PastSession]? = nil
  let open: (PastSession) -> Void
  /// The same switch as in Settings (LogsToggle).
  @AppStorage("logs") private var logs = true
  @State private var sessions: [PastSession]?
  @State private var removal: [PastSession]?
  @State private var deleteFailed = 0

  private var shown: [PastSession] { sessions ?? initial ?? [] }
  /// A Mac's list adds 8 points of its own on the left.
  private static var leading: CGFloat {
    #if os(macOS)
    HistorySize.margin - 8
    #else
    HistorySize.margin
    #endif
  }
  private var inset: EdgeInsets { EdgeInsets(top: 0, leading: Self.leading, bottom: 0, trailing: HistorySize.margin) }
  var body: some View {
    List {
      // The title, then the switch and Delete All on a row of their own, and
      // a clear gap before the list. No explanation lines.
      VStack(alignment: .leading, spacing: 14) {
        Text(T("Sessions with \(title)")).font(.title2.weight(.semibold))
        HStack(spacing: 12) {
          Toggle(T("Keep session logs"), isOn: $logs).onChange(of: logs) { _, on in _ = live_logs(on ? 1 : 0) }
            #if os(macOS)
            .toggleStyle(.checkbox)
            #endif
          Spacer(minLength: 0)
          let old = shown.filter { !$0.live }
          if !old.isEmpty { Button(T("Delete all…")) { removal = old }.buttonStyle(.borderless) }
        }
      }.listRowSeparator(.hidden).listRowInsets(inset).padding(.top, 8).padding(.bottom, 18)
      ForEach(shown) { s in
        Button { open(s) } label: { HistoryRow(session: s).contentShape(Rectangle()) }
          .buttonStyle(.plain).listRowInsets(inset)
          .contextMenu { if !s.live { Button(T("Delete…"), role: .destructive) { removal = [s] } } }
          #if os(iOS)
          .swipeActions { if !s.live { Button(T("Delete"), role: .destructive) { removal = [s] } } }
          #endif
      }
    }
    .listStyle(.plain)
    .scrollContentBackground(.hidden)
    .overlay {
      if sessions?.isEmpty == true {
        ContentUnavailableView(T("No sessions yet"), systemImage: "chart.xyaxis.line",
          description: Text(T("Connect to \(title) and it shows up here.")))
      }
    }
    .confirmationDialog(HistoryText.deleting(removal?.count ?? 0),
      isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }), titleVisibility: .visible,
      presenting: removal
    ) { gone in
      Button(T("Delete"), role: .destructive) {
        Task {
          let failed = await reader.delete(gone.map(\.id))
          sessions = await reader.sessions()
          if failed > 0 { deleteFailed = failed }
        }
      }
    } message: { _ in Text(T("This can’t be undone.")) }
    .alert(N(deleteFailed, "Couldn’t delete that session", "Couldn’t delete \(deleteFailed) sessions"),
      isPresented: Binding(get: { deleteFailed > 0 }, set: { if !$0 { deleteFailed = 0 } })) {
      Button(T("OK")) {}
    } message: { Text(deleteFailed == 1 ? T("It’s still here. Try again later.") : T("They’re still here. Try again later.")) }
    .task {
      while !Task.isCancelled {
        let new = await reader.sessions()
        if new != sessions { sessions = new }
        try? await Task.sleep(for: .seconds(new.contains(where: \.live) ? 5 : 30))
      }
    }
  }
}

#endif
struct HistoryRow: View {
  let session: PastSession
  #if os(iOS)
  @Environment(\.horizontalSizeClass) private var size
  #endif
  private var narrow: Bool {
    #if os(iOS)
    size == .compact
    #else
    false
    #endif
  }
  #if os(tvOS)
  private static let wide: CGFloat = 400, last: CGFloat = 180, dot: CGFloat = 14, bar: CGFloat = 14
  #else
  private static let wide: CGFloat = 150, last: CGFloat = 74, dot: CGFloat = 8, bar: CGFloat = 7
  #endif
  private var name: some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(session.live ? T("Running now") : HistoryText.day(session.start)).fontWeight(.semibold)
        .foregroundStyle(session.live ? Color.live : .primary)
      Text("\(HistoryText.clock(session.start)) · \(HistoryText.length(session.length))").font(HistorySize.small).foregroundStyle(.secondary)
    }.lineLimit(1).minimumScaleFactor(0.7)
  }
  private var verdict: some View {
    VStack(alignment: .leading, spacing: 7) {
      HStack(spacing: Self.dot - 1) {
        Circle().fill(Color.health(session.verdict.colour)).frame(width: Self.dot, height: Self.dot)
        Text(session.verdict.word)
      }
      HistoryRibbon(marks: session.marks).frame(height: Self.bar)
    }
  }
  private var numbers: some View {
    VStack(alignment: .trailing, spacing: 2) {
      Text(HistoryText.size(Double(session.bytes)))
    }.font(HistorySize.small).monospacedDigit().foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.7)
  }
  var body: some View {
    if narrow {
      VStack(alignment: .leading, spacing: 10) {
        HStack(alignment: .top) {
          name
          Spacer(minLength: 8)
          numbers
        }
        verdict
      }.padding(.vertical, 6).accessibilityElement(children: .combine)
    } else {
      HStack(spacing: 20) {
        name.frame(width: HistoryRow.wide, alignment: .leading)
        verdict
        numbers.frame(width: HistoryRow.last, alignment: .trailing)
      }.padding(.vertical, 8).accessibilityElement(children: .combine)
    }
  }
}

extension Color {
  static let well = adaptive(light: (0x1F, 0x8A, 0x5B), dark: (0x3F, 0xB2, 0x7F))
  static let trouble = adaptive(light: (0xC9, 0x2A, 0x1E), dark: (0xE5, 0x60, 0x5A))
  /// As the mark: 2 well, 1 rough, 0 in trouble. 3 is neither.
  static func health(_ n: Int) -> Color {
    switch n {
    case 0: .trouble
    case 1: .stutter
    case 2: .well
    default: .secondary
    }
  }
}

/// A session or a part of it as one bar: how it felt from left to right, with
/// room where nothing was connected.
struct HistoryRibbon: View {
  /// `health` for each step, 3 where nothing was connected.
  let marks: [UInt8]
  var body: some View {
    Canvas { g, size in
      guard !marks.isEmpty else { return }
      let step = size.width / CGFloat(marks.count), thin = min(size.height / 5, 3)
      let bar = CGRect(x: 0, y: thin, width: size.width, height: size.height - 2 * thin)
      var inside = g
      inside.clip(to: Path(roundedRect: bar, cornerRadius: bar.height / 2))
      inside.fill(Path(bar), with: .style(.quaternary))
      // Runs of one kind, the worst last: a second in a long day still shows,
      // and a lost connection stands out by its height too.
      for kind in [2, 1, 0] as [UInt8] {
        var i = 0
        while i < marks.count {
          guard marks[i] == kind else { i += 1; continue }
          let from = i
          while i < marks.count, marks[i] == kind { i += 1 }
          let least: CGFloat = kind == 2 ? 0 : 2.5
          let w = max(CGFloat(i - from) * step + (kind == 2 ? 0.5 : 0), least)
          let x = min((CGFloat(from) + CGFloat(i - from) / 2) * step - w / 2, size.width - w)
          if kind == 0 {
            g.fill(Path(roundedRect: CGRect(x: max(x, 0), y: 0, width: w, height: size.height), cornerRadius: 1), with: .color(.trouble))
          } else {
            inside.fill(Path(CGRect(x: max(x, 0), y: bar.minY, width: w, height: bar.height)), with: .color(.health(Int(kind))))
          }
        }
      }
    }.accessibilityHidden(true)
  }
}

// MARK: One session

#if !os(tvOS)
/// The page with a title of its own, as on iPhone.
struct HistoryPage: View {
  let title: String
  let session: PastSession
  let reader: HistoryReader
  #if UI_TEST
  /// Where the pointer is, for pictures of the whole window.
  static var pointer: CGPoint?
  #else
  private static let pointer: CGPoint? = nil
  #endif
  var body: some View {
    HistoryPageBody(title: title, session: session, reader: reader, pointer: Self.pointer)
      .navigationTitle(session.live ? T("Running now") : HistoryText.day(session.start))
      #if os(iOS)
      .navigationBarTitleDisplayMode(.inline)
      #elseif os(macOS)
      .modifier(BackInLine())
      #endif
  }
}

#if os(macOS)
/// The Back button with its left edge over the page's text. The system's own
/// stands 16 points left of it, and a toolbar has no way to move it.
private struct BackInLine: ViewModifier {
  @Environment(\.dismiss) private var dismiss
  func body(content: Content) -> some View {
    content.navigationBarBackButtonHidden().toolbar {
      ToolbarItem(placement: .navigation) {
        Button { dismiss() } label: {
          Image(systemName: "chevron.backward").font(.system(size: 15, weight: .medium)).frame(width: 36, height: 36)
            .contentShape(Circle()).glassEffect(.regular.interactive(), in: Circle())
        }.buttonStyle(.plain).accessibilityLabel(T("Back")).help(T("Back"))
          .padding(.leading, HistorySize.margin - 4) // the toolbar's own 4 come before it
      }.sharedBackgroundVisibility(.hidden)
    }
  }
}
#endif

struct HistoryPageBody: View {
  let title: String
  @State var session: PastSession
  let reader: HistoryReader
  /// Snapshots start on a part, with the pointer somewhere.
  var initial: ClosedRange<Double>? = nil
  var pointer: CGPoint? = nil
  /// The part shown, or all of it.
  @State private var view: ClosedRange<Double>?
  @State private var data = HistoryData()
  @State private var total = HistoryColumn()
  @State private var verdict: HistoryVerdict?
  @State private var width: CGFloat = 0
  /// Where the pointer is, in time, for a line through every chart.
  @State private var hover: Double?
  @State private var all = false

  private var shown: ClosedRange<Double> { view ?? session.range }
  private var span: Double { shown.upperBound - shown.lowerBound }
  private struct Want: Equatable {
    var shown: ClosedRange<Double>
    var width: CGFloat
  }

  /// Show a part inside the session, no closer than 20 seconds.
  private func look(_ from: Double, _ to: Double) {
    let whole = session.range
    let span = min(max(to - from, 20), whole.upperBound - whole.lowerBound)
    let start = min(max(from, whole.lowerBound), whole.upperBound - span)
    let new = start...(start + span)
    view = new == whole ? nil : new
  }
  private func reset() { view = nil }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 16) {
        heading
        card
        ribbon.zIndex(2)
        notable
        HistoryLanes(session: session, data: data, shown: shown, hover: $hover, pointer: pointer, look: look, reset: reset)
          .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
          .zIndex(1)
        ranOn
      }.padding(.horizontal, HistorySize.margin).padding(.vertical, 16).frame(maxWidth: 1100).frame(maxWidth: .infinity, alignment: HistorySize.side)
    }
    .onAppear { if view == nil, let initial { view = initial } }
    .task(id: Want(shown: shown, width: width)) { await read() }
    .task(id: session.live) {
      // A running session grows at the right edge, at most a point at a time.
      while session.live && !Task.isCancelled {
        try? await Task.sleep(for: .seconds(min(max(span / max(Double(width) / 2, 1), 1), 15)))
        guard let new = await reader.sessions().first(where: { $0.id == session.id }) else { return }
        let follows = view.map { $0.upperBound >= session.range.upperBound - 1 } ?? false
        let grown = new.range.upperBound - session.range.upperBound
        session = new
        if follows, let v = view { look(v.lowerBound + grown, v.upperBound + grown) }
      }
    }
  }
  private func read() async {
    guard width > 0 else { return }
    let shown = shown
    let new = await reader.columns(session.id, shown.lowerBound, shown.upperBound, max(20, Int(width / 2)))
    // Mid-drag, only the last view matters.
    if Task.isCancelled { return }
    data = HistoryData(range: shown, columns: new)
    let sum = await reader.columns(session.id, shown.lowerBound, shown.upperBound, 1).first ?? HistoryColumn()
    let said = await reader.verdict(session.id, shown.lowerBound, shown.upperBound)
    if Task.isCancelled { return }
    (total, verdict) = (sum, said)
  }

  private var heading: some View {
    let (title, line) = HistoryText.heading(session, view)
    return VStack(alignment: .leading, spacing: 3) {
      Text(title).font(.title2.weight(.semibold))
      HStack(spacing: 8) {
        Text(line).foregroundStyle(.secondary)
        if view != nil { Button(T("Show all of it")) { reset() }.buttonStyle(.borderless).tint(.blue) }
      }
      if view == nil, let dropped = HistoryText.dropped(session) { Text(dropped).font(.callout).foregroundStyle(.secondary) }
    }.monospacedDigit()
  }

  private var card: some View {
    let said = verdict ?? session.verdict
    let figures = HistoryText.figures(said)
    let words = VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 9) {
        Circle().fill(Color.health(said.colour)).frame(width: 10, height: 10)
        Text(said.word).font(.title3.weight(.semibold))
      }
      Text(said.line).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }
    let each = ForEach(figures, id: \.1) { value, name in
      VStack(alignment: .leading, spacing: 1) {
        Text(value).font(.title3.weight(.semibold)).monospacedDigit()
        Text(name).font(.callout).foregroundStyle(.secondary)
      }.lineLimit(1).fixedSize().accessibilityElement(children: .combine)
    }
    let numbers = HStack(alignment: .top, spacing: 26) { each }
    return ViewThatFits(in: .horizontal) {
      HStack(alignment: .top, spacing: 24) {
        words.frame(minWidth: 260, idealWidth: 260, maxWidth: .infinity, alignment: .leading)
        numbers
      }
      VStack(alignment: .leading, spacing: 14) {
        words
        numbers
      }.frame(maxWidth: .infinity, alignment: .leading)
      // A phone, in a language with long words.
      VStack(alignment: .leading, spacing: 14) {
        words
        VStack(alignment: .leading, spacing: 8) { each }
      }.frame(maxWidth: .infinity, alignment: .leading)
    }
    .padding(.horizontal, 20).padding(.vertical, 16)
    .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 14))
  }

  private var ribbon: some View {
    VStack(spacing: 6) {
      HistoryRibbon(marks: data.marks).frame(height: HistorySize.ribbon + 6)
        .overlay(alignment: .topLeading) {
          GeometryReader { geo in
            if let hover, shown.contains(hover) {
              Rectangle().fill(.primary).frame(width: 1).offset(x: (hover - shown.lowerBound) / span * geo.size.width)
            }
          }
        }
        .modifier(HistoryPointer(session: session, data: data, shown: shown, hover: $hover, look: look, reset: reset))
        .accessibilityElement().accessibilityLabel(T("How it went: \((verdict ?? session.verdict).word)"))
      HistoryTimes(shown: shown)
    }
  }

  // MARK: Worth a look

  /// The worst few stretches in order of time, or all of them.
  @ViewBuilder private var notable: some View {
    let every = verdict?.rough ?? [], rough = every.filter { all || $0.rank < 3 }
    let changes = session.changes.filter { shown.contains($0.at) }.sorted { $0.at < $1.at }
    if !rough.isEmpty || !changes.isEmpty {
      VStack(alignment: .leading, spacing: 0) {
        HStack {
          Text(T("Worth a look")).font(.callout.weight(.semibold)).foregroundStyle(.secondary)
          Spacer()
          if every.count > 3 { Button(all ? T("Show the worst 3") : T("Show all \(every.count)")) { all.toggle() }.buttonStyle(.borderless).font(.callout) }
        }.padding(.bottom, 6)
        ForEach(rough, id: \.self) { r in
          row(HistoryText.clock(r.from, seconds: span < 1200), r.why) { look(r) }
        }
        if let a = changes.first, let b = changes.last {
          row(HistoryText.clock(a.at, seconds: span < 1200), HistoryText.codec(changes)) { look(a.at - 60, b.at + 60) }
        }
      }
    }
  }
  private func look(_ r: HistoryVerdict.Rough) {
    let room = max(30, (r.to - r.from) * 0.15)
    look(r.from - room, r.to + room)
  }
  private func row(_ time: String, _ what: String, _ go: @escaping () -> Void) -> some View {
    Button(action: go) { line(time, what) }.buttonStyle(.plain)
  }
  private func line(_ time: String, _ what: String) -> some View {
    VStack(spacing: 0) {
      Divider()
      HStack(spacing: 10) {
        Text(time).fontWeight(.medium).frame(width: HistorySize.compact ? 84 : 104, alignment: .leading)
        Text(what).foregroundStyle(.secondary).multilineTextAlignment(.leading)
        Spacer(minLength: 0)
        Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.tertiary)
      }.padding(.vertical, 4).frame(minHeight: HistorySize.row).monospacedDigit().contentShape(Rectangle())
    }
  }

  // MARK: Hardware

  /// Hardware, codec and average load, both sides.
  @ViewBuilder private var ranOn: some View {
    if !session.viewer.isEmpty || !session.host.isEmpty {
      DisclosureGroup(T("Computers and codec")) {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 300), spacing: 24, alignment: .topLeading)], alignment: .leading, spacing: 16) {
          ForEach(HistoryText.sides(session, title, total), id: \.0) { side($0.0, $0.1) }
        }.padding(.top, 10)
      }
    }
  }
  private func side(_ name: String, _ facts: [[String]]) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(name).fontWeight(.medium)
      if facts.isEmpty { Text(T("Not in this log")).foregroundStyle(.secondary) }
      Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 14, verticalSpacing: 4) {
        ForEach(facts.filter { $0.count == 2 }, id: \.[0]) { f in
          GridRow {
            Text(f[0]).foregroundStyle(.secondary)
            Text(f[1]).textSelection(.enabled)
          }
        }
      }
    }.font(.callout)
  }
}

#endif

@MainActor var deviceWord: String {
  #if os(macOS)
  T("Mac")
  #elseif os(tvOS)
  "Apple TV"
  #else
  UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
  #endif
}

// MARK: The charts

struct HistoryData {
  var range: ClosedRange<Double> = 0...1
  var columns: [HistoryColumn] = []
  var marks: [UInt8] { columns.map(\.mark) }
  func at(_ t: Double) -> HistoryColumn? {
    let i = Int((t - range.lowerBound) / (range.upperBound - range.lowerBound) * Double(columns.count))
    return columns.indices.contains(i) ? columns[i] : nil
  }
}
extension HistoryColumn {
  /// `health`, or 3 where nothing was connected. A lost connection counts
  /// until the next one.
  fileprivate var mark: UInt8 { seconds == 0 && health != 0 ? 3 : UInt8(health) }
}

/// Times under a chart, on round numbers of the clock.
struct HistoryTimes: View {
  let shown: ClosedRange<Double>
  static func steps(_ shown: ClosedRange<Double>, _ width: CGFloat) -> (Double, [Double]) {
    let span = shown.upperBound - shown.lowerBound
    let all: [Double] = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 14400, 21600]
    let step = all.first { span / $0 <= max(Double(width) / Double(HistorySize.tick * 3.7), 2) } ?? 43200
    let zone = Double(TimeZone.current.secondsFromGMT(for: Date(timeIntervalSince1970: shown.lowerBound)))
    let first = ((shown.lowerBound + zone) / step).rounded(.up) * step - zone
    return (step, Array(stride(from: first, through: shown.upperBound, by: step)))
  }
  var body: some View {
    Canvas { g, size in
      let (step, times) = Self.steps(shown, size.width)
      for t in times {
        let x = CGFloat((t - shown.lowerBound) / (shown.upperBound - shown.lowerBound)) * size.width
        guard x > HistorySize.tick, x < size.width - HistorySize.tick else { continue }
        g.draw(Text(HistoryText.clock(t, seconds: step < 60)).font(HistorySize.tiny).monospacedDigit().foregroundStyle(.secondary),
               at: CGPoint(x: x, y: size.height / 2), anchor: .center)
      }
    }.frame(height: HistorySize.head * 0.75).accessibilityHidden(true)
  }
}

/// Every value of one moment, beside the pointer.
struct HistoryCard: View {
  let session: PastSession
  let data: HistoryData
  let t: Double
  var body: some View {
    let c = data.at(t) ?? HistoryColumn()
    VStack(alignment: .leading, spacing: 3) {
      Text(HistoryText.clock(t, seconds: data.range.upperBound - data.range.lowerBound < 7200)).fontWeight(.semibold).padding(.bottom, 2)
      if c.seconds == 0 {
        let gap = session.breaks.first { $0.from - 1 <= t && t <= $0.to }
        Text(gap?.why ?? T("Not connected"))
        if let gap, gap.to > gap.from { Text(T("Back after \(HistoryText.length(gap.to - gap.from))")).foregroundStyle(.secondary) }
      } else {
        line(T("Delay"), c.delay > 0 ? T("\(decimals(Double(c.delay), 0)) ms") : "–")
        line(T("Frame rate"), T("\(decimals(Double(c.pictures), 0)) fps"))
        line(T("Bitrate"), HistoryText.rate(Double(c.kbps)))
        line(T("Longest wait"), c.delay > 0 || c.wait > 0 ? T("\(decimals(Double(c.wait), 0)) ms") : "–")
        line(T("Lost"), T("\(decimals(Double(c.loss), 1))%"))
      }
    }
    .font(HistorySize.small).monospacedDigit().padding(.horizontal, 12).padding(.vertical, 10)
    .frame(width: HistorySize.card, alignment: .leading)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
    .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(.separator) }
    .shadow(color: .black.opacity(0.25), radius: 10, y: 4)
  }
  private func line(_ name: String, _ value: String) -> some View {
    HStack {
      Text(name).foregroundStyle(.secondary)
      Spacer()
      Text(value)
    }
  }
}

#if !os(tvOS)
/// The pointer on a chart that spans its whole width: the card beside it, and
/// dragging, pinching and scrolling to look closer.
private struct HistoryPointer: ViewModifier {
  let session: PastSession
  let data: HistoryData
  let shown: ClosedRange<Double>
  @Binding var hover: Double?
  var pointer: CGPoint? = nil
  let look: (Double, Double) -> Void
  let reset: () -> Void
  @State private var size = CGSize.zero
  @State private var at: CGPoint?
  @State private var card = CGSize.zero
  /// Where a mouse drag last was, while it slides the chart.
  @State private var grab: CGFloat?
  @State private var pinch: ClosedRange<Double>?

  private var span: Double { shown.upperBound - shown.lowerBound }
  private func x(_ t: Double) -> CGFloat { CGFloat((t - shown.lowerBound) / span) * size.width }
  private func time(_ x: CGFloat) -> Double { shown.lowerBound + Double(min(max(x / max(size.width, 1), 0), 1)) * span }
  private func point(_ p: CGPoint?) { (at, hover) = (p, p.map { time($0.x) }) }

  func body(content: Content) -> some View {
    content
      .contentShape(Rectangle())
      #if os(iOS)
      // A finger that rests shows the numbers at once; a swipe up or down
      // scrolls the page; across, it slides a zoomed chart (UIKit's own
      // recognizers, which leave the page's scrolling alone).
      .gesture(HistoryHold { p in point(p) })
      .gesture(HistorySlide(enabled: shown != session.range) { dx in
        let by = -Double(dx / max(size.width, 1)) * span
        look(shown.lowerBound + by, shown.upperBound + by)
      })
      #else
      .gesture(drag)
      #endif
      .simultaneousGesture(MagnifyGesture().onChanged { v in
        let base = pinch ?? shown
        pinch = base
        let t = base.lowerBound + Double(min(max(v.startLocation.x / max(size.width, 1), 0), 1)) * (base.upperBound - base.lowerBound)
        let by = 1 / Double(max(v.magnification, 0.01))
        look(t - (t - base.lowerBound) * by, t + (base.upperBound - t) * by)
      }.onEnded { _ in pinch = nil })
      .onTapGesture(count: 2) { reset() }
      #if os(iOS)
      .onTapGesture { p in point(at == nil ? p : nil) }
      #else
      .background {
        ScrollCatcher { dx, dy, x in
          if abs(dx) > abs(dy) {
            let by = -Double(dx / max(size.width, 1)) * span
            look(shown.lowerBound + by, shown.upperBound + by)
          } else {
            let t = time(x), by = exp(-Double(dy) * 0.006)
            look(t - (t - shown.lowerBound) * by, t + (shown.upperBound - t) * by)
          }
        } wants: { dy in dy > 0 || shown != session.range }
      }
      .onContinuousHover { phase in
        if case .active(let p) = phase { point(p) } else { point(nil) }
      }
      #endif
      .overlay(alignment: .topLeading) {
        if let at, !data.columns.isEmpty {
          // Beside the pointer, never under it, and inside the chart's width.
          let left = at.x + 12 + HistorySize.card > size.width && at.x > HistorySize.card + 12
          HistoryCard(session: session, data: data, t: time(at.x))
            .onGeometryChange(for: CGSize.self) { $0.size } action: { card = $0 }
            .offset(x: left ? at.x - 12 - HistorySize.card : at.x + 12,
                    y: size.height > card.height ? min(max(at.y - card.height / 2, 0), size.height - card.height) : at.y - card.height / 2)
            .allowsHitTesting(false)
        }
      }
      .onGeometryChange(for: CGSize.self) { $0.size } action: { new in
        size = new
        if let pointer { point(CGPoint(x: pointer.x * new.width, y: pointer.y * new.height)) }
      }
      .onChange(of: shown) { if let at { hover = time(at.x) } }
  }
  #if os(macOS)
  /// A mouse dragged across slides a zoomed chart, as a finger does.
  private var drag: some Gesture {
    DragGesture(minimumDistance: 6).onChanged { v in
      let last = grab ?? v.startLocation.x
      grab = v.location.x
      guard shown != session.range else { return }
      let by = -Double((v.location.x - last) / max(size.width, 1)) * span
      look(shown.lowerBound + by, shown.upperBound + by)
    }.onEnded { _ in grab = nil }
  }
  #endif
}

#if os(iOS)
/// A finger resting 0.2 s: where it is, at once and as it moves. The card
/// stays when it lifts.
struct HistoryHold: UIGestureRecognizerRepresentable {
  let at: (CGPoint) -> Void
  func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
    let g = UILongPressGestureRecognizer()
    g.minimumPressDuration = 0.2
    g.allowableMovement = 10
    return g
  }
  func handleUIGestureRecognizerAction(_ g: UILongPressGestureRecognizer, context: Context) {
    if g.state == .began || g.state == .changed { at(context.converter.localLocation) }
  }
}
/// A swipe that goes across: how far since the last call. One that goes up
/// or down is never begun, so the page scrolls.
struct HistorySlide: UIGestureRecognizerRepresentable {
  let enabled: Bool
  let by: (CGFloat) -> Void
  final class Coordinator: NSObject, UIGestureRecognizerDelegate {
    var last: CGFloat = 0
    func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
      guard let pan = g as? UIPanGestureRecognizer else { return false }
      let v = pan.velocity(in: pan.view)
      return abs(v.x) > abs(v.y) * 1.5
    }
  }
  func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }
  func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
    let g = UIPanGestureRecognizer()
    g.maximumNumberOfTouches = 1
    g.delegate = context.coordinator
    return g
  }
  func updateUIGestureRecognizer(_ g: UIPanGestureRecognizer, context: Context) { g.isEnabled = enabled }
  func handleUIGestureRecognizerAction(_ g: UIPanGestureRecognizer, context: Context) {
    let x = g.translation(in: g.view).x
    if g.state == .began { context.coordinator.last = 0 }
    by(x - context.coordinator.last)
    context.coordinator.last = x
  }
}
#endif

#if os(macOS)
/// Takes the scroll wheel over a view, which a page inside a ScrollView can't
/// otherwise have. Leaves what `wants` refuses, and any scroll that began
/// elsewhere, to the page.
private struct ScrollCatcher: NSViewRepresentable {
  let scroll: (CGFloat, CGFloat, CGFloat) -> Void
  let wants: (CGFloat) -> Bool
  final class Catcher: NSView {
    var scroll: (CGFloat, CGFloat, CGFloat) -> Void = { _, _, _ in }
    var wants: (CGFloat) -> Bool = { _ in false }
    private var monitor: Any?
    private var mine = false
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      if let monitor { NSEvent.removeMonitor(monitor) }
      monitor = window == nil ? nil : NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self] e in
        self?.take(e) == true ? nil : e
      }
    }
    private func take(_ e: NSEvent) -> Bool {
      guard e.window === window else { return false }
      let p = convert(e.locationInWindow, from: nil)
      let line: CGFloat = e.hasPreciseScrollingDeltas ? 1 : 12
      let (dx, dy) = (e.scrollingDeltaX * line, e.scrollingDeltaY * line)
      // A trackpad says when a scroll begins; a wheel's turns stand alone.
      if e.phase == .began || (e.phase.isEmpty && e.momentumPhase.isEmpty) {
        mine = bounds.contains(p) && wants(abs(dx) > abs(dy) ? 0 : dy)
      }
      guard mine else { return false }
      scroll(dx, dy, p.x)
      return true
    }
  }
  func makeNSView(context: Context) -> Catcher { Catcher() }
  func updateNSView(_ view: Catcher, context: Context) { (view.scroll, view.wants) = (scroll, wants) }
}
#endif

#endif

/// Delay, frame rate and bitrate, one below the other on the same times.
struct HistoryLanes: View {
  let session: PastSession
  let data: HistoryData
  let shown: ClosedRange<Double>
  @Binding var hover: Double?
  var pointer: CGPoint?
  let look: (Double, Double) -> Void
  let reset: () -> Void
  /// Milliseconds a finished frame waited, before it counts as a stutter.
  private static let stutter: Float = 250
  private var tall: CGFloat { HistorySize.lane }
  private var gap: CGFloat { HistorySize.gap }

  private struct Lane {
    var name, note: String
    var top: Double
    /// Below 0 leaves a gap: unknown isn't zero.
    var value: (HistoryColumn) -> Double
  }
  private var lanes: [Lane] {
    let cs = data.columns.filter { $0.seconds > 0 }
    func most(_ part: Double, _ value: (HistoryColumn) -> Double) -> Double {
      let all = cs.map(value).filter { $0 > 0 }.sorted()
      return all.isEmpty ? 0 : all[min(all.count - 1, Int(Double(all.count) * part))]
    }
    let slow = most(0.98) { Double($0.delay) }, fast = most(1) { Double($0.pictures) }
    let rate = most(0.98) { Double($0.kbps) / 1000 }, peak = most(1) { Double($0.kbps) / 1000 }
    let delay = [25, 50, 100, 200, 400, 800].first { $0 >= slow * 1.1 } ?? 1600
    let frames = [30, 60, 120, 240].first { $0 >= fast } ?? 480
    let step = pow(10, floor(log10(max(rate * 1.1, 0.01))))
    let mbps = ([1, 2, 3, 5, 10].first { $0 * step >= rate * 1.1 } ?? 10) * step
    let top = mbps.formatted(.number.precision(.fractionLength(0...2)))
    return [
      Lane(name: T("Delay"), note: T("0 to \(decimals(Double(delay), 0)) ms"), top: delay) { $0.delay > 0 ? Double($0.delay) : -1 },
      Lane(name: T("Frame rate"), note: T("0 to \(decimals(Double(frames), 0)) fps"), top: frames) { Double($0.pictures) },
      Lane(name: T("Bitrate"), note: peak > mbps ? T("0 to \(top) Mb/s, peaks cut off") : T("0 to \(top) Mb/s"), top: mbps) { Double($0.kbps) / 1000 },
    ]
  }

  var body: some View {
    let lanes = lanes
    let height = CGFloat(lanes.count) * (HistorySize.head + tall) + CGFloat(lanes.count - 1) * gap
    Canvas { g, size in
      for (i, lane) in lanes.enumerated() {
        let y = CGFloat(i) * (HistorySize.head + tall + gap) + HistorySize.head
        g.draw(Text(lane.name).font(HistorySize.small.weight(.semibold)) + Text("  \(lane.note)").font(HistorySize.tiny).foregroundStyle(.secondary),
               at: CGPoint(x: 0, y: y - HistorySize.head + 1), anchor: .topLeading)
        draw(&g, lane, y...(y + tall), size.width, stutters: i == 0)
      }
      if let hover, shown.contains(hover) {
        g.fill(Path(CGRect(x: x(hover, size.width), y: HistorySize.head - 4, width: 1, height: size.height - HistorySize.head + 4)), with: .style(.primary.opacity(0.55)))
      }
    }
    .frame(height: height)
    #if os(tvOS)
    // Beside the line, and centred: a remote has no height of its own.
    .overlay {
      GeometryReader { geo in
        if let hover, shown.contains(hover), !data.columns.isEmpty {
          let x = x(hover, geo.size.width), left = x + 20 + HistorySize.card > geo.size.width
          HistoryCard(session: session, data: data, t: hover)
            .frame(height: height)
            .offset(x: left ? x - 20 - HistorySize.card : x + 20)
        }
      }
    }
    #else
    .modifier(HistoryPointer(session: session, data: data, shown: shown, hover: $hover, pointer: pointer, look: look, reset: reset))
    #endif
    .accessibilityElement()
    .accessibilityLabel(T("Delay, frame rate and bitrate from \(HistoryText.clock(shown.lowerBound)) to \(HistoryText.clock(shown.upperBound))"))
  }
  private func x(_ t: Double, _ width: CGFloat) -> CGFloat {
    CGFloat((t - shown.lowerBound) / (shown.upperBound - shown.lowerBound)) * width
  }
  private func draw(_ g: inout GraphicsContext, _ lane: Lane, _ y: ClosedRange<CGFloat>, _ width: CGFloat, stutters: Bool) {
    let cs = data.columns, span = data.range.upperBound - data.range.lowerBound
    // The columns may be from a moment ago, so they are placed by their time.
    func at(_ i: Int) -> CGFloat { x(data.range.lowerBound + (Double(i) + 0.5) / Double(cs.count) * span, width) }
    func place(_ v: Double) -> CGFloat { y.upperBound - CGFloat(min(v / lane.top, 1)) * (y.upperBound - y.lowerBound) }
    var inside = g
    inside.clip(to: Path(CGRect(x: 0, y: y.lowerBound - 2, width: width, height: y.upperBound - y.lowerBound + 4)))
    for t in HistoryTimes.steps(shown, width).1 {
      inside.fill(Path(CGRect(x: x(t, width), y: y.lowerBound, width: 1, height: y.upperBound - y.lowerBound)), with: .style(.separator.opacity(0.5)))
    }
    inside.fill(Path(CGRect(x: 0, y: y.upperBound, width: width, height: 1)), with: .style(.separator))
    var i = 0
    while i < cs.count {
      guard cs[i].seconds > 0, lane.value(cs[i]) >= 0 else { i += 1; continue }
      var line = Path()
      let first = at(i)
      var last = first
      line.move(to: CGPoint(x: first, y: place(lane.value(cs[i]))))
      i += 1
      while i < cs.count, cs[i].seconds > 0, lane.value(cs[i]) >= 0 {
        last = at(i)
        line.addLine(to: CGPoint(x: last, y: place(lane.value(cs[i]))))
        i += 1
      }
      // A single moment is a point, wide enough to see.
      if first == last {
        last += 2
        line.addLine(to: CGPoint(x: last, y: line.currentPoint?.y ?? 0))
      }
      var area = line
      area.addLine(to: CGPoint(x: last, y: y.upperBound))
      area.addLine(to: CGPoint(x: first, y: y.upperBound))
      inside.fill(area, with: .style(.primary.opacity(0.07)))
      inside.stroke(line, with: .style(.primary.opacity(0.75)), style: StrokeStyle(lineWidth: 1.3, lineJoin: .round))
    }
    if stutters {
      for (i, c) in cs.enumerated() where c.wait >= Self.stutter {
        g.fill(Path(CGRect(x: at(i) - 1, y: y.upperBound - 10, width: 2, height: 10)), with: .color(.stutter))
      }
    }
    if let hover, let c = data.at(hover), c.seconds > 0, lane.value(c) >= 0 {
      let p = CGPoint(x: x(hover, width), y: place(lane.value(c)))
      g.fill(Path(ellipseIn: CGRect(x: p.x - 3.5, y: p.y - 3.5, width: 8, height: 8)), with: .style(.primary))
    }
  }
}
