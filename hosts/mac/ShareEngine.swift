import AppKit
import ApplicationServices
import Combine

// The engine's end of the share link (core/live/src/share.rs): the Laminar app
// reads this computer's sharing state from here and sends commands back. Only
// this user's processes can connect. LAMINAR_SHARE_SOCK picks a test socket.
@MainActor enum ShareEngine {
  private static var server: OpaquePointer?
  private static var watch: AnyCancellable?
  /// nil: the list of devices can't be read at the moment.
  static var login: ((Bool) -> [String]?)?
  private static var pending: [String] = []
  private static var possible = false

  static func syncLogin() {
    possible = login != nil && control && ControlAccess.whole
    if let login { pending = login(possible) ?? pending }
  }

  /// Extra things sharing needs, in the order Share asks for them. The virtual
  /// microphone adds itself here: ("mic", "Virtual microphone", installed, optional).
  /// More steps after screen and control. The virtual microphone is the
  /// first: a viewer's voice reaches apps here once it is set up.
  static var extraSteps: [() -> (id: String, title: String, done: Bool, optional: Bool)] = [
    { ("mic", micError.isEmpty ? T("Virtual microphone") : micError, !MicDriver.needsInstall, true) },
  ]
  static var micError = ""

  static func start(_ menu: HostMenu, _ live: OpaquePointer?) {
    guard server == nil else { return }
    if flags.contains("--share") {
      HostMenu.shareSwitch = true
      HostMenu.quit = quit
    }
    let path = ProcessInfo.processInfo.environment["LAMINAR_SHARE_SOCK"] ?? ""
    server = live_share_serve(path, nil) { _, text in
      guard let text, let data = String(cString: text).data(using: .utf8),
            let command = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
      else { return }
      DispatchQueue.main.async { MainActor.assumeIsolated { ShareEngine.handle(command, HostMenu.shared) } }
    }
    // An administrator may switch login on while this host is waiting.
    Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { _ in
      MainActor.assumeIsolated { syncLogin(); menu.refresh(); publish(menu) }
    }
    guard let server else { return }
    // Where viewers can reach this Mac, added to every status by the core.
    if let live { _ = live_share_follow(server, live) }
    // The web client's page, for browsers. `--page 0` is its usual port.
    if let live, let port = argument("--page").flatMap(UInt16.init) { _ = live_share_page(server, live, port) }
    watch = menu.objectWillChange
      .debounce(for: .milliseconds(30), scheduler: RunLoop.main)
      .sink { _ in MainActor.assumeIsolated { publish(menu) } }
    // A download that the last host didn't finish goes on where it stopped.
    var model = DictationModel()
    if dictation_setup(nil, 0, &model) == 1 { _ = dictation_setup(nil, 1, &model) }
    publish(menu)
  }

  /// `--setup`: before sharing is first switched on. Asks macOS for what the
  /// page's buttons say and tells it when it is there. No viewer can connect: it
  /// has no listener. The page starts the real engine in its place; it also ends
  /// once the app is gone.
  static func setUp() async -> Never {
    let path = ProcessInfo.processInfo.environment["LAMINAR_SHARE_SOCK"] ?? ""
    server = live_share_serve(path, nil) { _, text in
      guard let text else { return }
      let line = String(cString: text)
      if line.contains("\"stop\"") { exit(0) }
      guard let command = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
            command["cmd"] as? String == "install" else { return }
      DispatchQueue.main.async { MainActor.assumeIsolated { ShareEngine.ask(command["id"] as? String) } }
    }
    guard server != nil else { exit(1) }
    // A test has its own socket, and no app.
    while !path.isEmpty || appIsOpen {
      let screen = screenAllowed()
      if let data = try? JSONSerialization.data(withJSONObject: ["state": "setup", "steps": permissions(screen: screen)] as [String: Any]),
         let text = String(data: data, encoding: .utf8) { _ = live_share_publish(server!, text) }
      try? await Task.sleep(for: .seconds(1))
    }
    exit(0)
  }

  /// The app around the engine. It has the second name when other people get it (clients/apple/release.sh).
  nonisolated static var appIsOpen: Bool {
    ["in.kix.laminar.live", "com.dreambard.laminar"].contains { !NSRunningApplication.runningApplications(withBundleIdentifier: $0).isEmpty }
  }

  /// Ask macOS (again): that puts Laminar in its Screen Recording list, or
  /// from 27.3 on under "Recently Requested" behind +, but only for a while.
  private static func ask(_ id: String?) {
    if id == "screen" { _ = CGRequestScreenCaptureAccess() }
    if id == "control" && !ControlAccess.whole { ControlAccess.request() }
  }

  /// A running program may not notice that it was allowed, if the person tells
  /// macOS to reopen it later. A new one of the same app does, so ask that.
  static func screenAllowed() -> Bool {
    if CGPreflightScreenCaptureAccess() { return true }
    let new = Process()
    new.executableURL = Bundle.main.executableURL
    new.arguments = [screenCheck]
    new.standardOutput = FileHandle.nullDevice
    guard (try? new.run()) != nil else { return false }
    new.waitUntilExit()
    return new.terminationStatus == 0
  }
  nonisolated static let screenCheck = "--screen-allowed"

  /// What macOS has to allow. Without the second, viewers can only watch.
  private static func permissions(screen: Bool = CGPreflightScreenCaptureAccess()) -> [[String: Any]] {
    [
      ["id": "screen", "title": T("Screen Recording"), "done": screen, "optional": false],
      ["id": "control", "title": ControlAccess.title, "done": ControlAccess.whole, "optional": true, "limited": ControlAccess.limited],
    ]
  }

  static func stop() {
    if let server { live_share_stop(server) }
    server = nil
    watch = nil
  }

  /// Quit from the menu bar. The agent that keeps the engine running
  /// (LaunchAgent in Share.swift) would start it again, so it goes first. It
  /// stays installed: sharing is back at the next login, or with the switch.
  static func quit() {
    let unload = Process()
    unload.executableURL = URL(fileURLWithPath: "/bin/launchctl")
    unload.arguments = ["bootout", "gui/\(getuid())/\((Bundle.main.bundleIdentifier ?? "in.kix.laminar.host").replacingOccurrences(of: ".host", with: ".share"))"]
    if (try? unload.run()) != nil { unload.waitUntilExit() }
    NSApp.terminate(nil)
  }

  static func handle(_ c: [String: Any], _ menu: HostMenu) {
    let on = c["on"] as? Bool ?? false
    switch c["cmd"] as? String {
    case "allow_pairing": menu.allow = on
    case "audio": if menu.audioAvailable { menu.audio = on }
    case "remove": if let id = c["id"] as? String { menu.remove(id, c["only"] as? Bool ?? false) }
    case "disconnect": menu.end()
    case "install" where c["id"] as? String == "mic":
      // macOS asks for an administrator password; sound stops for a moment.
      DispatchQueue.global().async {
        let failure = (try? MicDriver.install()) == nil ? T("Couldn’t set up the microphone.") : ""
        DispatchQueue.main.async {
          MainActor.assumeIsolated {
            micError = failure
            publish(menu)
          }
        }
      }
    case "install": ask(c["id"] as? String)
    case "dictation":
      // Turning it on downloads the model in the background; looking is instant.
      var model = DictationModel()
      _ = dictation_setup(nil, Int32(c["action"] as? Int ?? 0), &model)
      publish(menu)
    case "stop":
      stop()
      NSApp.terminate(nil)
    default: break // control: view only needs the session's owner thread (not yet).
    }
  }

  static func status(_ menu: HostMenu) -> [String: Any] {
    let state: String = switch menu.state {
    case .streaming, .adapting: menu.watching == nil ? "ready" : "streaming"
    case .connecting, .reconnecting: "connecting"
    case .unreachable, .lost, .asleep, .unknown: "unreachable"
    case .ready: "ready"
    }
    let devices: [[String: Any]] = menu.viewers.map { device in
      var d: [String: Any] = ["id": device.id, "name": device.name, "live": menu.watching?.id == device.id]
      if !device.added.isEmpty { d["added"] = device.added }
      if let date = UserDefaults.standard.object(forKey: device.id) as? Date {
        d["last_seen"] = UInt64(max(0, date.timeIntervalSince1970))
      }
      return d
    }
    let steps = permissions() + extraSteps.map { s in
      let s = s()
      return ["id": s.id, "title": s.title, "done": s.done, "optional": s.optional] as [String: Any]
    }
    var status: [String: Any] = [
      "state": state, "name": menu.name, "controlling": menu.watching != nil && control,
      "login_possible": possible, "login_pending": pending,
      "stats": menu.stats, "allow_pairing": menu.allow,
      "audio": menu.audio, "devices": devices, "steps": steps,
    ]
    status["dictation"] = dictation()
    if let viewer = menu.watching?.name { status["viewer"] = viewer }
    return status
  }

  /// Optional dictation's model (docs/dictation.md), as dictation_setup says.
  static func dictation() -> [String: Any] {
    var model = DictationModel()
    let state = dictation_setup(nil, 0, &model)
    let why = withUnsafeBytes(of: model.why) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
    let name = [0: "off", 1: "downloading", 2: "ready", 3: "failed"][state] ?? "failed"
    return ["state": name, "have": model.have, "total": model.total, "why": why]
  }

  private static var following = false

  static func publish(_ menu: HostMenu) {
    // While the model downloads, the page's progress moves twice a second.
    if !following, dictation()["state"] as? String == "downloading" {
      following = true
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
        MainActor.assumeIsolated {
          following = false
          publish(menu)
        }
      }
    }
    guard let server,
          let data = try? JSONSerialization.data(withJSONObject: status(menu)),
          let text = String(data: data, encoding: .utf8)
    else { return }
    _ = live_share_publish(server, text)
  }
}
