import SwiftUI

// Sessions on Apple TV. The list and one session, moved through
// with the remote or a controller: on the charts, left and right move the card
// and a press looks closer. Menu goes back a step at a time.

/// Rows and small buttons here: focus fills them, as in the rail.
private struct TVLineStyle: ButtonStyle {
  func makeBody(configuration: Configuration) -> some View { Line(configuration: configuration) }
  private struct Line: View {
    let configuration: Configuration
    @Environment(\.isFocused) private var focused
    var body: some View {
      configuration.label
        .padding(.horizontal, 24)
        .background(focused ? Color.line : .clear, in: RoundedRectangle(cornerRadius: 18))
        .padding(.horizontal, -24)
        .opacity(configuration.isPressed ? 0.7 : 1)
    }
  }
}

/// The logs switch as a row: the system's own can't be read here while it has
/// focus, light on light.
private struct TVSwitchStyle: ToggleStyle {
  func makeBody(configuration: Configuration) -> some View {
    Button { configuration.isOn.toggle() } label: {
      HStack {
        configuration.label
        Spacer(minLength: 0)
        Text(configuration.isOn ? T("On") : T("Off")).foregroundStyle(.secondary)
      }.frame(minHeight: HistorySize.row)
    }.buttonStyle(TVLineStyle())
  }
}

struct TVSessions: View {
  let title: String
  let reader: HistoryReader
  let close: () -> Void
  @State private var sessions: [PastSession]?
  @State private var opened: PastSession?
  /// The part of the opened session on show, or all of it.
  @State private var part: ClosedRange<Double>?
  @State private var removal: [PastSession]?
  @State private var failed = 0
  @FocusState private var focus: UInt64?

  private var list: some View {
    let old = sessions?.filter { !$0.live } ?? []
    return ScrollView {
      VStack(alignment: .leading, spacing: 8) {
        HStack(alignment: .top, spacing: 40) {
          VStack(alignment: .leading, spacing: 10) {
            Text(T("Sessions with \(title)")).font(.system(size: 48, weight: .bold))
          }
          Spacer(minLength: 0)
          if !old.isEmpty { Button(T("Delete all…")) { removal = old }.buttonStyle(TVKeyStyle(width: 260, height: 76)) }
        }.focusSection()
        LogsToggle().toggleStyle(TVSwitchStyle()).padding(.vertical, 16)
        if sessions?.isEmpty == true {
          VStack(alignment: .leading, spacing: 10) {
            Text(T("No sessions yet")).font(.system(size: 38, weight: .semibold))
            Text(T("Connect to \(title) and it shows up here.")).foregroundStyle(.secondary)
          }.padding(.top, 40)
        }
        ForEach(sessions ?? []) { s in
          Button { opened = s } label: { HistoryRow(session: s).frame(minHeight: 96) }
            .buttonStyle(TVLineStyle()).focused($focus, equals: s.id)
            .contextMenu { if !s.live { Button(T("Delete…"), role: .destructive) { removal = [s] } } }
          Divider()
        }
      }.padding(.horizontal, HistorySize.margin).padding(.vertical, 60)
    }
  }
  var body: some View {
    ZStack {
      if let opened {
        TVSession(title: title, session: opened, reader: reader, view: $part)
      } else {
        list
      }
    }
    .font(.system(size: 29))
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .environment(\.colorScheme, .dark)
    .foregroundStyle(Color.mist)
    .background(Color.abyss.ignoresSafeArea())
    .onExitCommand {
      if part != nil {
        part = nil
      } else if let last = opened {
        opened = nil
        // Back on the row it came from.
        Task { focus = last.id }
      } else {
        close()
      }
    }
    .confirmationDialog(HistoryText.deleting(removal?.count ?? 0),
      isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }), titleVisibility: .visible,
      presenting: removal
    ) { gone in
      Button(T("Delete"), role: .destructive) {
        Task {
          failed = await reader.delete(gone.map(\.id))
          sessions = await reader.sessions()
        }
      }
    } message: { _ in Text(T("This can’t be undone.")) }
    .alert(N(failed, "Couldn’t delete that session", "Couldn’t delete \(failed) sessions"),
      isPresented: Binding(get: { failed > 0 }, set: { if !$0 { failed = 0 } })) {
      Button(T("OK")) {}
    } message: { Text(failed == 1 ? T("It’s still here. Try again later.") : T("They’re still here. Try again later.")) }
    .task {
      while !Task.isCancelled {
        let new = await reader.sessions()
        if new != sessions { sessions = new }
        #if FIXTURE
        // --tv-session=3 opens the third row, for pictures.
        if opened == nil, let n = argument("--tv-session").flatMap(Int.init), new.indices.contains(n - 1) { opened = new[n - 1] }
        #endif
        try? await Task.sleep(for: .seconds(new.contains(where: \.live) ? 5 : 30))
      }
    }
  }
}

private struct TVSession: View {
  let title: String
  @State var session: PastSession
  let reader: HistoryReader
  @Binding var view: ClosedRange<Double>?
  @State private var data = HistoryData()
  @State private var total = HistoryColumn()
  @State private var verdict: HistoryVerdict?
  /// Where the card is, in time.
  @State private var cursor: Double?
  /// The last move on the charts: moves that follow it quickly go further.
  @State private var moved = (at: Date.distantPast, by: 0.0)
  @State private var every = false
  @State private var hardware = false
  @FocusState private var charts: Bool

  private var shown: ClosedRange<Double> { view ?? session.range }
  private var span: Double { shown.upperBound - shown.lowerBound }
  private var said: HistoryVerdict { verdict ?? session.verdict }

  /// Show a part inside the session, no closer than 20 seconds.
  private func look(_ from: Double, _ to: Double) {
    let whole = session.range
    let span = min(max(to - from, 20), whole.upperBound - whole.lowerBound)
    let start = min(max((from + to - span) / 2, whole.lowerBound), whole.upperBound - span)
    let new = start...(start + span)
    view = new == whole ? nil : new
    if let at = cursor, !new.contains(at) { cursor = start + span / 2 }
  }
  private func whole() { view = nil }
  private func move(_ way: MoveCommandDirection) {
    guard way == .left || way == .right else { return }
    let sign = way == .left ? -1.0 : 1.0, now = Date()
    let on = now.timeIntervalSince(moved.at) < 0.35 && moved.by * sign > 0
    let by = on ? min(abs(moved.by) * 1.5, 12) * sign : sign
    moved = (now, by)
    let at = cursor ?? shown.lowerBound + span / 2
    cursor = min(max(at + by * span / 240, shown.lowerBound), shown.upperBound - span / 1000)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 30) {
        heading
        card
        ribbon
        notable
        VStack(alignment: .leading, spacing: 18) {
          HistoryLanes(session: session, data: data, shown: shown, hover: charts ? $cursor : .constant(nil), look: look, reset: whole)
          HistoryTimes(shown: shown)
        }
        .padding(24)
        .background(charts ? Color.raised : .clear, in: RoundedRectangle(cornerRadius: 28))
        .padding(.horizontal, -24)
        .focusable()
        .focused($charts)
        .onMoveCommand(perform: move)
        .onTapGesture {
          guard let at = cursor else { return }
          look(at - (at - shown.lowerBound) / 4, at + (shown.upperBound - at) / 4)
        }
        .onChange(of: charts) { if charts, cursor.map({ !shown.contains($0) }) ?? true { cursor = shown.lowerBound + span / 2 } }
        ranOn
      }.padding(.horizontal, HistorySize.margin).padding(.vertical, 60)
    }
    .task(id: shown) { await read() }
    .task(id: session.live) {
      while session.live && !Task.isCancelled {
        try? await Task.sleep(for: .seconds(min(max(span / 880, 2), 15)))
        guard let new = await reader.sessions().first(where: { $0.id == session.id }) else { return }
        let follows = view.map { $0.upperBound >= session.range.upperBound - 1 } ?? false
        let grown = new.range.upperBound - session.range.upperBound
        session = new
        if follows, let v = view { look(v.lowerBound + grown, v.upperBound + grown) }
      }
    }
  }
  private func read() async {
    let shown = shown
    let new = await reader.columns(session.id, shown.lowerBound, shown.upperBound, 880)
    if Task.isCancelled { return }
    data = HistoryData(range: shown, columns: new)
    let sum = await reader.columns(session.id, shown.lowerBound, shown.upperBound, 1).first ?? HistoryColumn()
    let said = await reader.verdict(session.id, shown.lowerBound, shown.upperBound)
    if Task.isCancelled { return }
    (total, verdict) = (sum, said)
  }

  private var heading: some View {
    let (name, line) = HistoryText.heading(session, view)
    return HStack(alignment: .top) {
      VStack(alignment: .leading, spacing: 6) {
        Text("\(Text(title).fontWeight(.semibold).foregroundStyle(Color.mist)) / \(T("Sessions"))").font(HistorySize.small).foregroundStyle(.secondary)
        Text(name).font(.system(size: 48, weight: .bold))
        Text(line).foregroundStyle(.secondary)
        if view == nil, let dropped = HistoryText.dropped(session) { Text(dropped).font(HistorySize.small).foregroundStyle(.secondary) }
      }.monospacedDigit()
      Spacer(minLength: 0)
      if view != nil { Button(T("Show all of it")) { whole() }.buttonStyle(TVKeyStyle(width: 300, height: 76)) }
    }.focusSection()
  }
  private var card: some View {
    HStack(alignment: .top, spacing: 60) {
      VStack(alignment: .leading, spacing: 10) {
        HStack(spacing: 16) {
          Circle().fill(Color.health(said.colour)).frame(width: 18, height: 18)
          Text(said.word).font(.system(size: 38, weight: .semibold))
        }
        Text(said.line).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      }.frame(maxWidth: .infinity, alignment: .leading)
      ForEach(HistoryText.figures(said), id: \.1) { value, name in
        VStack(alignment: .leading, spacing: 4) {
          Text(value).font(.system(size: 38, weight: .semibold)).monospacedDigit()
          Text(name).font(HistorySize.small).foregroundStyle(.secondary)
        }.fixedSize()
      }
    }
    .padding(32).background(Color.raised, in: RoundedRectangle(cornerRadius: 24))
  }
  private var ribbon: some View {
    VStack(spacing: 8) {
      HistoryRibbon(marks: data.marks).frame(height: HistorySize.ribbon + 6)
        .accessibilityElement().accessibilityLabel(T("How it went: \(said.word)"))
      HistoryTimes(shown: shown)
    }
  }

  @ViewBuilder private var notable: some View {
    let changes = session.changes.filter { shown.contains($0.at) }.sorted { $0.at < $1.at }
    if !said.rough.isEmpty || !changes.isEmpty {
      VStack(alignment: .leading, spacing: 0) {
        HStack {
          Text(T("Worth a look")).fontWeight(.semibold).foregroundStyle(.secondary)
          Spacer()
          if said.rough.count > 3 {
            Button(every ? T("Show the worst 3") : T("Show all \(said.rough.count)")) { every.toggle() }.buttonStyle(TVKeyStyle(width: 340, height: 64))
          }
        }.padding(.bottom, 10).focusSection()
        ForEach(said.rough.filter { every || $0.rank < 3 }, id: \.self) { r in
          let room = max(30, (r.to - r.from) * 0.15)
          row(r.from, r.why) { look(r.from - room, r.to + room) }
        }
        if let a = changes.first, let b = changes.last { row(a.at, HistoryText.codec(changes)) { look(a.at - 60, b.at + 60) } }
      }
    }
  }
  private func row(_ t: Double, _ what: String, _ go: @escaping () -> Void) -> some View {
    line(HistoryText.clock(t, seconds: span < 1200), what, go)
  }
  private func line(_ time: String, _ what: String, _ go: @escaping () -> Void) -> some View {
    Button(action: go) {
      HStack(spacing: 24) {
        Text(time).fontWeight(.medium).frame(width: 220, alignment: .leading)
        Text(what).foregroundStyle(.secondary).lineLimit(2).multilineTextAlignment(.leading)
        Spacer(minLength: 0)
        Image(systemName: "chevron.right").font(.system(size: 22, weight: .semibold)).foregroundStyle(.tertiary)
      }.frame(minHeight: HistorySize.row).monospacedDigit()
    }.buttonStyle(TVLineStyle())
  }

  @ViewBuilder private var ranOn: some View {
    if !session.viewer.isEmpty || !session.host.isEmpty {
      Button { hardware.toggle() } label: {
        HStack {
          Text(T("Computers and codec")).fontWeight(.medium)
          Spacer()
          Image(systemName: hardware ? "chevron.up" : "chevron.down").font(.system(size: 22, weight: .semibold)).foregroundStyle(.tertiary)
        }.frame(minHeight: HistorySize.row)
      }.buttonStyle(TVLineStyle())
      if hardware {
        HStack(alignment: .top, spacing: 60) {
          ForEach(HistoryText.sides(session, title, total), id: \.0) { name, facts in
            VStack(alignment: .leading, spacing: 10) {
              Text(name).fontWeight(.medium)
              if facts.isEmpty { Text(T("Not in this log")).foregroundStyle(.secondary) }
              Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 28, verticalSpacing: 8) {
                ForEach(facts.filter { $0.count == 2 }, id: \.[0]) { f in
                  GridRow {
                    Text(f[0]).foregroundStyle(.secondary)
                    Text(f[1])
                  }
                }
              }
            }.font(HistorySize.small).frame(maxWidth: .infinity, alignment: .leading)
          }
        }.focusable() // So the page scrolls down to it.
      }
    }
  }
}
