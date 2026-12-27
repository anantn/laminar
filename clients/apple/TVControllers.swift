import CoreHaptics
import GameController
import SwiftUI

// What this Apple TV really delivers from each controller. Apple's headers
// promise more than some models give, so list what the system reports and
// remember what was seen to work. The same text goes to controllers.txt.
@MainActor private final class ControllerProbe: ObservableObject {
  struct Row: Identifiable {
    let id: ObjectIdentifier
    var name = "", kind = ""
    var held = "", seen: Set<String> = []
    var axes = ""
    var extras: [String] = []
    var rate = 0
  }
  @Published var rows: [Row] = []
  @Published var steam = SteamPad.Status.notAsked
  @Published var canRumble = false
  private var timer: Timer?
  private var events: [ObjectIdentifier: Int] = [:]
  private var seen: [ObjectIdentifier: Set<String>] = [:]
  private var rates: [ObjectIdentifier: (since: Double, count: Int, rate: Int)] = [:]
  private var saved = 0.0
  private var last: [ObjectIdentifier: String] = [:]
  private(set) var pressed = 0.0

  func start() {
    SteamPad.shared.start()
    SteamPad.shared.rest(false)
    timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { [weak self] _ in
      MainActor.assumeIsolated { self?.sample() }
    }
  }
  func stop() {
    timer?.invalidate()
    timer = nil
    SteamPad.shared.rest(true)
    SteamPad.shared.stop()
    for c in GCController.controllers() {
      c.physicalInputProfile.valueDidChangeHandler = nil
      for b in c.physicalInputProfile.allButtons { b.preferredSystemGestureState = .enabled }
      if c.motion?.sensorsRequireManualActivation == true { c.motion?.sensorsActive = false }
    }
    save()
  }
  func rumble() {
    if SteamPad.shared.snapshot.status == .reading(motors: true) {
      SteamPad.shared.pulse(strength: 200, ms: 400)
    }
    for c in GCController.controllers() {
      guard let engine = c.haptics?.createEngine(withLocality: .default) else { continue }
      let event = CHHapticEvent(eventType: .hapticContinuous,
        parameters: [CHHapticEventParameter(parameterID: .hapticIntensity, value: 0.8)], relativeTime: 0, duration: 0.4)
      guard let pattern = try? CHHapticPattern(events: [event], parameters: []) else { continue }
      try? engine.start()
      try? engine.makePlayer(with: pattern).start(atTime: 0)
      engine.notifyWhenPlayersFinished { _ in withExtendedLifetime(engine) { .stopEngine } }
    }
  }
  private func rate(_ id: ObjectIdentifier, _ count: Int) -> Int {
    let now = CACurrentMediaTime()
    guard let r = rates[id] else {
      rates[id] = (now, count, 0)
      return 0
    }
    if now - r.since >= 1 { rates[id] = (now, count, Int((Double(count - r.count) / (now - r.since)).rounded())) }
    return rates[id]!.rate
  }
  private func note(_ row: inout Row, _ held: [String]) {
    row.held = held.sorted().joined(separator: "  ")
    seen[row.id, default: []].formUnion(held)
    row.seen = seen[row.id] ?? []
    // A press or a release, not a hold: a stuck button must not block Back.
    if last[row.id, default: ""] != row.held { pressed = CACurrentMediaTime() }
    last[row.id] = row.held
  }
  private func sample() {
    var next: [Row] = []
    let controllers = GCController.controllers()
    for c in controllers where c.extendedGamepad != nil {
      let id = ObjectIdentifier(c), profile = c.physicalInputProfile
      if profile.valueDidChangeHandler == nil {
        // The system keeps some buttons for its own gestures unless asked.
        for b in profile.allButtons { b.preferredSystemGestureState = .disabled }
        if c.motion?.sensorsRequireManualActivation == true { c.motion?.sensorsActive = true }
        profile.valueDidChangeHandler = { [weak self] _, _ in
          MainActor.assumeIsolated { self?.events[id, default: 0] += 1 }
        }
      }
      var row = Row(id: id, name: c.vendorName ?? T("Controller"), kind: c.productCategory)
      note(&row, profile.buttons.filter { $0.value.isPressed }.map(\.key))
      if let g = c.extendedGamepad {
        row.axes = String(format: "Sticks %+.2f %+.2f   %+.2f %+.2f     Triggers %.2f  %.2f", // English
          g.leftThumbstick.xAxis.value, g.leftThumbstick.yAxis.value,
          g.rightThumbstick.xAxis.value, g.rightThumbstick.yAxis.value, g.leftTrigger.value, g.rightTrigger.value)
      }
      row.extras.append("Offered: " + profile.buttons.keys.sorted().joined(separator: ", ")) // English
      if let g = c.extendedGamepad as? GCDualSenseGamepad {
        row.extras.append(String(format: "Touchpad %+.2f %+.2f", g.touchpadPrimary.xAxis.value, g.touchpadPrimary.yAxis.value)) // English
        row.extras.append("Adaptive triggers: offered") // English
      }
      if let m = c.motion {
        row.extras.append(String(format: "Motion %+.1f %+.1f %+.1f", m.rotationRate.x, m.rotationRate.y, m.rotationRate.z) // English
          + (m.hasRotationRate ? "" : " (no gyro)")) // English
      } else { row.extras.append("Motion: none") } // English
      let places = c.haptics?.supportedLocalities.map(\.rawValue).sorted().joined(separator: ", ")
      row.extras.append("Rumble: " + (places ?? "none")) // English
      row.extras.append("Light: " + (c.light == nil ? "none" : "yes") + "     Battery: " // English
        + (c.battery.map { "\(Int($0.batteryLevel * 100))%" } ?? "none"))
      row.rate = rate(id, events[id] ?? 0)
      next.append(row)
    }
    let (status, state, reports) = SteamPad.shared.snapshot
    if case .reading = status, let s = state {
      var row = Row(id: ObjectIdentifier(SteamPad.shared), name: "Steam Controller", kind: "Read directly over Bluetooth") // English
      note(&row, SteamPad.State.names.filter { s.buttons & $0.bit != 0 }.map(\.name))
      func f(_ v: Int16) -> Double { Double(v) / 32767 }
      row.axes = String(format: "Sticks %+.2f %+.2f   %+.2f %+.2f     Triggers %.2f  %.2f", // English
        f(s.left.x), f(s.left.y), f(s.right.x), f(s.right.y), f(s.triggers.x), f(s.triggers.y))
      row.extras = [
        String(format: "Trackpads %+.2f %+.2f   %+.2f %+.2f     Pressure %d  %d", // English
          f(s.leftPad.x), f(s.leftPad.y), f(s.rightPad.x), f(s.rightPad.y), Int(s.pressure.x), Int(s.pressure.y)),
        String(format: "Motion %+.0f %+.0f %+.0f °/s", f(s.gyro.x) * 2000, f(s.gyro.y) * 2000, f(s.gyro.z) * 2000), // English
      ]
      row.rate = rate(row.id, reports)
      next.append(row)
    }
    rows = next
    if steam != status { steam = status }
    let rumble = status == .reading(motors: true) || controllers.contains { $0.haptics != nil }
    if canRumble != rumble { canRumble = rumble }
    if CACurrentMediaTime() - saved > 5 { save() }
  }
  private func save() {
    saved = CACurrentMediaTime()
    guard !rows.isEmpty else { return }
    let text = rows.map { r in
      ([r.name + " · " + r.kind + " · \(r.rate) changes/s", r.axes] + r.extras // English
        + ["Pressed so far: " + r.seen.sorted().joined(separator: ", ")]).joined(separator: "\n") // English
    }.joined(separator: "\n\n")
    try? FileManager.default.createDirectory(at: viewerDirectory, withIntermediateDirectories: true)
    try? Data((text + "\n").utf8).write(to: viewerDirectory.appendingPathComponent("controllers.txt"))
  }
}

struct TVControllers: View {
  @StateObject private var probe = ControllerProbe()
  private enum Focus { case title, rumble }
  @FocusState private var focus: Focus?
  let close: () -> Void

  @ViewBuilder private var steamStatus: some View {
    switch probe.steam {
    case .notAsked, .reading: EmptyView()
    case .refused:
      Text(T("A Steam Controller needs Bluetooth access. Allow it in Settings, under Privacy and Security."))
        .foregroundStyle(Color.coral)
    case .bluetoothOff:
      Text(T("Bluetooth is off. Turn it on to use a Steam Controller.")).foregroundStyle(Color.coral)
    case .looking:
      Text(T("Looking for a Steam Controller…")).foregroundStyle(Color.haze)
    case .connecting:
      Text(T("Found a Steam Controller. Connecting…"))
    case .unreadable:
      Text(T("The Steam Controller is connected, but Laminar can’t read it. Only some of its buttons work for now."))
        .foregroundStyle(Color.coral)
    }
  }

  private func card(_ row: ControllerProbe.Row) -> some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(alignment: .firstTextBaseline) {
        Text(row.name).font(.system(size: 34, weight: .semibold))
        Text(row.kind).font(.system(size: 25)).foregroundStyle(Color.haze)
        Spacer()
        Text(T("\(row.rate) changes/s")).font(.system(size: 25, design: .monospaced)).foregroundStyle(Color.haze)
      }
      Text(row.held.isEmpty ? T("Press a button") : row.held).font(.system(size: 31, weight: .medium))
        .foregroundStyle(row.held.isEmpty ? Color.haze : Color.flow).lineLimit(1)
      Text(row.axes).font(.system(size: 25, design: .monospaced))
      ForEach(row.extras, id: \.self) {
        Text($0).font(.system(size: 23, design: .monospaced)).foregroundStyle(Color.haze)
      }
      Text(row.seen.isEmpty ? T("Pressed so far: nothing") : T("Pressed so far: \(row.seen.sorted().joined(separator: ", "))"))
        .font(.system(size: 25))
    }
    .padding(36).frame(maxWidth: .infinity, alignment: .leading)
    .background(Color.raised, in: RoundedRectangle(cornerRadius: 28))
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 36) {
      HStack(spacing: 30) {
        Text(T("Controllers")).font(.system(size: 57, weight: .bold))
          .focusable(!probe.canRumble).focusEffectDisabled().focused($focus, equals: .title)
        Text(T("Back on the remote leaves")).font(.system(size: 27)).foregroundStyle(Color.haze)
        Spacer()
        if probe.canRumble {
          Button(T("Rumble")) { probe.rumble() }.buttonStyle(TVKeyStyle(width: 260, height: 76))
            .focused($focus, equals: .rumble)
        }
      }.font(.system(size: 29, weight: .medium))
      Text(T("Test a controller here. Press a button or move a stick, and it shows below."))
        .font(.system(size: 31)).foregroundStyle(Color.haze)
      if probe.rows.isEmpty && probe.steam != .connecting && probe.steam != .unreadable {
        Text(T("No controller is connected. Pair one in Settings, under Remotes and Devices."))
          .font(.system(size: 31)).foregroundStyle(Color.haze)
      }
      steamStatus.font(.system(size: 27))
      ScrollView { VStack(spacing: 30) { ForEach(probe.rows) { card($0) } } }.scrollClipDisabled()
    }
    .padding(.horizontal, 90).padding(.vertical, 60)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .foregroundStyle(Color.mist)
    .background(Color.abyss.ignoresSafeArea())
    .onChange(of: probe.canRumble, initial: true) {
      focus = probe.canRumble ? .rumble : .title
    }
    // B and Menu are being tested. Only Back on the Siri Remote leaves.
    .onExitCommand {
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) {
        if CACurrentMediaTime() - probe.pressed > 0.6 { close() }
      }
    }
    .onAppear { probe.start() }
    .onDisappear { probe.stop() }
  }
}
