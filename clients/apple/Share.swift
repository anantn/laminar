#if os(macOS)
import AppKit
import Security
import SwiftUI

// This Mac: the app's sharing page. Viewing never needs any of this; nothing
// is installed or asked for until Share is first switched on. The sharing
// engine is the signed "Laminar Host.app" at a fixed path, so its Screen
// Recording grant and Keychain pairings survive app updates. The page talks to
// it over the share link (core/live/src/share.rs), which only this user's
// processes can open.

struct ShareDevice: Codable, Identifiable, Equatable {
  var id = "", name = ""
  var last_seen: UInt64?
  var live = false
  /// The devices it let in, which go with it when it is removed.
  var added: [String]?
}

struct ShareStep: Codable, Identifiable, Equatable {
  var id = "", title = ""
  var done = false, optional = false
  /// Allowed only for apps the person chose. Missing from a host that doesn't know.
  var limited: Bool?
}

/// One way to reach this Mac, as a viewer types it (core/live/src/reach.rs).
struct ShareAddress: Codable, Equatable {
  var via = "", name = "", address = ""
}

struct BrowserPage: Codable, Equatable {
  var port: UInt16
  var url, why, link: String

  var note: String {
    if !url.isEmpty { return T("Only the Tailscale account that owns this computer can open this page.") }
    return switch why {
    case "": ""
    case "missing": T("Laminar can’t find Tailscale on this Mac. Install it first.")
    case "tailscale": T("Tailscale must be running and signed in, and sharing over Tailscale must be on.")
    case "https": T("Turn on HTTPS certificates in Tailscale’s settings first.")
    case "account": T("Laminar can’t tell which Tailscale account owns this Mac.")
    case "port": T("Port \(port) isn’t available on this Mac. Another app may be using it.")
    default: T("Couldn’t open the web page over Tailscale. Laminar will keep trying.")
    }
  }
}

struct ShareStatus: Codable, Equatable {
  var state = "off", name = ""
  var viewer: String?
  var controlling = false
  var login_possible = false
  var login_pending: [String] = []
  var stats = ""
  var allow_pairing = true, audio = true
  var devices: [ShareDevice] = []
  var steps: [ShareStep] = []
  var addresses: [ShareAddress] = []
  var waiting = ""
  var page: BrowserPage?
  var requests: [AskRequest] = []
  var request_wait: UInt32 = 0
  var news: [LetIn] = []
  var dictation = ShareDictation()

  init() {}
  init(from decoder: Decoder) throws {
    // Missing fields keep their defaults, as serde(default) does.
    let c = try decoder.container(keyedBy: CodingKeys.self)
    func v<T: Decodable>(_ k: CodingKeys, _ d: T) -> T { (try? c.decodeIfPresent(T.self, forKey: k)) ?? d }
    state = v(.state, ""); name = v(.name, ""); viewer = v(.viewer, nil)
    controlling = v(.controlling, false); stats = v(.stats, "")
    login_possible = v(.login_possible, false); login_pending = v(.login_pending, [])
    allow_pairing = v(.allow_pairing, true); audio = v(.audio, true)
    devices = v(.devices, []); steps = v(.steps, [])
    addresses = v(.addresses, []); waiting = v(.waiting, "")
    page = v(.page, nil)
    requests = v(.requests, []); request_wait = v(.request_wait, 0); news = v(.news, [])
    dictation = v(.dictation, ShareDictation())
  }
}

/// Optional dictation's speech model, as the engine reports it.
struct ShareDictation: Codable, Equatable {
  var state = "off"  // off, downloading, ready, failed
  var have: UInt64 = 0, total: UInt64 = 0
  var why = ""
  init() {}
  init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    state = (try? c.decodeIfPresent(String.self, forKey: .state)) ?? "off"
    have = (try? c.decodeIfPresent(UInt64.self, forKey: .have)) ?? 0
    total = (try? c.decodeIfPresent(UInt64.self, forKey: .total)) ?? 0
    why = (try? c.decodeIfPresent(String.self, forKey: .why)) ?? ""
  }
  static let licence = URL(string: "https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/")!
  static func megabytes(_ bytes: UInt64) -> String { T("\((bytes + 500_000) / 1_000_000) MB") }
}

/// Where sharing keeps its files. LAMINAR_SHARE_HOME moves all of it (test
/// profiles), so a test never touches the real engine, agents or socket.
struct ShareFiles {
  let home: URL
  init(environment: [String: String] = ProcessInfo.processInfo.environment) {
    home = environment["LAMINAR_SHARE_HOME"].map { URL(fileURLWithPath: $0) }
      ?? FileManager.default.homeDirectoryForCurrentUser
  }
  var support: URL { home.appendingPathComponent("Library/Application Support/Laminar") }
  var socket: URL { support.appendingPathComponent("share.sock") }
  var settings: URL { support.appendingPathComponent("share.json") }
  var engine: URL { home.appendingPathComponent("Applications/Laminar Host.app") }
  /// What the engine prints, and beside it its session logs, as hosts/mac/desktop.sh has it.
  var logs: URL { home.appendingPathComponent("Library/Logs/laminar-host") }
  var agent: URL { home.appendingPathComponent("Library/LaunchAgents/\(LaunchAgent.label).plist") }
  var otherAgent: URL { home.appendingPathComponent("Library/LaunchAgents/\(LaunchAgent.other).plist") }
  /// The engine this app carries, copied to `engine` when Share is switched on.
  var embedded = Bundle.main.bundleURL.appendingPathComponent("Contents/Library/Sharing/Laminar Host.app")
}

/// How the engine is started. Read from share.json; the first Share-on of a
/// computer that already shares keeps what it used.
struct ShareSettings: Codable, Equatable {
  /// "auto:PORT": Tailscale while it runs, and this network if `lan`. Else the one address to use.
  var bind = ShareSettings.usual
  static let usual = "auto:8789"  // laminar_live::viewer::PORT
  /// What saved settings mean that name no address: a Mac from before 8789 keeps its port.
  static let before = "auto:49761"
  var control = true       // viewers may use the mouse and keyboard
  /// Listen on this network (Ethernet and Wi-Fi) too. On for a Mac that shares
  /// for the first time (`first`). Settings that don't mention it mean no.
  var lan = false
  var page = false
  static let first = ShareSettings(lan: true)
  init(bind: String = ShareSettings.usual, control: Bool = true, lan: Bool = false, page: Bool = false) {
    (self.bind, self.control, self.lan, self.page) = (bind, control, lan, page)
  }
  init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    let saved = try c.decodeIfPresent(String.self, forKey: .bind) ?? ""
    bind = saved.isEmpty ? Self.before : saved
    control = try c.decodeIfPresent(Bool.self, forKey: .control) ?? true
    lan = try c.decodeIfPresent(Bool.self, forKey: .lan) ?? false
    page = try c.decodeIfPresent(Bool.self, forKey: .page) ?? false
  }
  /// `moved`: this Mac no longer has the address in `bind`, so it isn't kept.
  mutating func choose(lan on: Bool, moved: Bool) {
    lan = on
    if moved, let port = bind.split(separator: ":").last { bind = "auto:\(port)" }
  }
  var arguments: [String] {
    // The engine finds its own addresses and follows them (listen.rs), so
    // Tailscale installed later, or a new address, needs nothing here.
    var a = ["--desktop", "virtual", "--share", "--bind", bind]
    if lan { a.append("--lan") }
    if page { a += ["--page", "0"] }
    a.append(control ? "--control" : "--view-only")
    return a
  }
}

// MARK: Before anyone signs in

struct LoginFiles: Sendable {
  struct Device: Decodable, Identifiable, Equatable {
    let id: UInt32
    let name: String
  }

  let engine: URL
  var folder = URL(fileURLWithPath: "/Library/Application Support/Laminar/Login", isDirectory: true) // English
  private var helper: String { "Laminar Login.bundle/Contents/MacOS/laminar-login" } // English
  var program: URL { engine.appendingPathComponent("Contents/Helpers/" + helper) }
  var installed: URL { folder.appendingPathComponent(helper) }
  var available: Bool { FileManager.default.isExecutableFile(atPath: program.path) }

  var on: Bool {
    var info = stat()
    let path = folder.appendingPathComponent("Paired/\(getuid())", isDirectory: false)
    return lstat(path.path, &info) == 0 && info.st_mode & S_IFMT == S_IFDIR
  }

  func read() -> [Device]? {
    var info = stat()
    guard lstat(folder.path, &info) == 0 else { return errno == ENOENT ? [] : nil }
    guard info.st_mode & S_IFMT == S_IFDIR else { return nil }
    let list = folder.appendingPathComponent("devices.json")
    // Turning off the last account leaves the key but neither list.
    if lstat(list.path, &info) != 0 {
      guard errno == ENOENT, lstat(folder.appendingPathComponent("allowed.json").path, &info) != 0,
            errno == ENOENT else { return nil }
      return []
    }
    guard info.st_mode & S_IFMT == S_IFREG, let data = try? Data(contentsOf: list),
          let devices = try? JSONDecoder().decode([Device].self, from: data),
          Set(devices.map(\.id)).count == devices.count,
          devices.allSatisfy({ !$0.name.isEmpty }) else { return nil }
    return devices
  }

  static func trusted(_ program: URL) -> Bool {
    var me: SecCode?, app: SecStaticCode?, info: CFDictionary?
    guard SecCodeCopySelf([], &me) == errSecSuccess, let me,
          SecCodeCheckValidity(me, [], nil) == errSecSuccess,
          SecCodeCopyStaticCode(me, [], &app) == errSecSuccess, let app,
          SecCodeCopySigningInformation(app, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
          let signature = info as? [String: Any],
          let team = signature[kSecCodeInfoTeamIdentifier as String] as? String,
          let id = signature[kSecCodeInfoIdentifier as String] as? String else { return false }
    // Development builds have .live on the viewer only.
    let host = id == "in.kix.laminar.live" ? "in.kix.laminar.host" : id + ".host"
    let rule = "identifier \"\(host)\" and anchor apple generic and certificate leaf[subject.OU] = \"\(team)\""
    let bundle = program.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    var requirement: SecRequirement?, helper: SecStaticCode?
    guard SecRequirementCreateWithString(rule as CFString, [], &requirement) == errSecSuccess, let requirement,
          SecStaticCodeCreateWithPath(bundle as CFURL, [], &helper) == errSecSuccess, let helper else { return false }
    let flags = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSCheckNestedCode | kSecCSCheckAllArchitectures)
    var error: Unmanaged<CFError>?
    let status = SecStaticCodeCheckValidityWithErrors(helper, flags, requirement, &error)
    error?.release()
    // The host itself has the same identifier.
    guard status == errSecSuccess, SecCodeCopySigningInformation(helper, [], &info) == errSecSuccess,
          let executable = (info as? [String: Any])?[kSecCodeInfoMainExecutable as String] as? URL else { return false }
    return executable.path == program.path
  }

  // Only the helper asks for an administrator.
  static func run(_ program: URL, _ arguments: [String]) -> (code: Int32, output: String) {
    let task = Process(), output = Pipe()
    task.executableURL = program
    task.arguments = arguments
    task.standardOutput = output
    guard (try? task.run()) != nil else { return (-1, "") }
    let bytes = output.fileHandleForReading.readDataToEndOfFile()
    task.waitUntilExit()
    guard task.terminationReason == .exit else { return (-1, "") }
    return (task.terminationStatus, String(decoding: bytes, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines))
  }

  func old() -> Bool? {
    guard Self.trusted(program), Self.trusted(installed) else { return nil }
    func version(_ url: URL) -> Int {
      let result = Self.run(url, ["allow", "version"])
      return result.code == 0 ? Int(result.output) ?? 0 : 0
    }
    return version(installed) < version(program)
  }

  enum Action: Sendable { case set(Bool), update, remove(UInt32) }

  func command(_ action: Action) -> (URL, [String]) {
    switch action {
    case .set(true): return (program, ["allow", "on"])
    case .set(false): return (available ? program : installed, ["allow", "off"])
    case .update: return (program, ["allow", "install"])
    case .remove(let id):
      // Even for the last device, "remove" would turn off every account.
      return (available ? program : installed, ["allow", "drop", String(id)])
    }
  }
}

@MainActor final class LoginAccess: ObservableObject {
  @Published private(set) var devices: [LoginFiles.Device]? = []
  @Published private(set) var on = false
  @Published private(set) var available = false
  @Published private(set) var old = false
  @Published private(set) var fileVault = false
  @Published private var action: LoginFiles.Action?
  var busy: Bool { action != nil }
  var shown: Bool {
    if case .set(let enabled) = action { return enabled }
    return on
  }
  @Published private(set) var error = ""
  @Published var still = false
  private let files: LoginFiles?
  private var checking: Task<Void, Never>?
  private var ask = false
  private static let changed = T("Laminar’s files on this Mac were changed, so nothing was done. Install Laminar again.")

  // Missing on older installations. Keep an unanswered question across launches.
  private static let stepKey = "offerRemoteSignIn"
  @Published private(set) var offer: Bool? {
    didSet { if files != nil { UserDefaults.standard.set(offer, forKey: Self.stepKey) } }
  }

  init(engine: URL) {
    #if !UI_TEST
    if !CommandLine.arguments.contains(where: { $0 == "--ui" || $0.hasPrefix("--ui-") }) {
      files = LoginFiles(engine: engine)
      offer = UserDefaults.standard.object(forKey: Self.stepKey) as? Bool
      return
    }
    #endif
    files = nil
    available = true
  }

  #if UI_TEST
  func example(_ flag: String) {
    devices = flag == "--ui-login-old" ? [LoginFiles.Device(id: 1, name: "Sam’s iPhone")] : []
    fileVault = flag == "--ui-filevault"
    on = flag == "--ui-login-on" || flag == "--ui-off-login"
    if flag == "--ui-login-step" { sharingStarted(everShared: false) }
  }
  #endif

  func sharingStarted(everShared: Bool) {
    if !everShared && offer == nil { offer = true }
  }

  func dismiss() { offer = false }

  static func failure(_ action: LoginFiles.Action, code: Int32?) -> String {
    guard let code else { return changed }
    guard code != 0 && code != 2, case .set(let wanted) = action else { return "" }
    return wanted ? T("Couldn’t turn on remote sign-in. Try again.") : T("Couldn’t turn off remote sign-in. Try again.")
  }

  func appear() {
    guard files != nil else { return }
    refresh()
    Task {
      fileVault = await Task.detached {
        LoginFiles.run(URL(fileURLWithPath: "/usr/bin/fdesetup"), ["isactive"]).code == 0
      }.value
    }
  }

  func refresh(afterUnpairing: Bool = false) {
    if afterUnpairing { ask = true }
    guard let files, !busy else { return }
    checking?.cancel()
    checking = Task {
      let (list, here, enabled) = await Task.detached { (files.read(), files.available, files.on) }.value
      guard !Task.isCancelled else { return }
      devices = list
      on = enabled
      available = here
      if ask {
        ask = false
        still = list?.isEmpty == false
      }
      guard here, enabled else { old = false; return }
      let update = await Task.detached { files.old() }.value
      guard !Task.isCancelled else { return }
      old = update == true
      if update == nil { error = Self.changed }
    }
  }

  func run(_ action: LoginFiles.Action) {
    guard let files, !busy else { return }
    checking?.cancel()
    self.action = action
    error = ""
    if case .set = action { dismiss() }
    Task {
      let (code, enabled) = await Task.detached { () -> (Int32?, Bool) in
        let (tool, words) = files.command(action)
        guard LoginFiles.trusted(tool) else { return (nil, files.on) }
        return (LoginFiles.run(tool, words).code, files.on)
      }.value
      on = enabled
      error = Self.failure(action, code: code)
      self.action = nil
      refresh()
    }
  }
}

// MARK: Sharing

@MainActor final class ShareModel: ObservableObject {
  static let shared = ShareModel()
  @Published var status: ShareStatus?
  @Published var settings = ShareSettings(bind: ShareSettings.before)
  /// What macOS allows, before sharing is switched on: nil until asked here.
  @Published private(set) var setup: ShareStatus?
  /// The engine runs only to ask for the permissions (`--setup`).
  private var settingUp: Date?
  /// Switched on here just now. If a permission is gone, it goes off again.
  private var fresh = false
  @Published var error = ""
  /// What the engine said before it restarted: macOS allowed the screen, the
  /// networks changed, or an update. The page keeps it while the new one starts.
  @Published private var held: ShareStatus?
  var shown: ShareStatus? { status ?? (installed && quiet == .starting ? held : nil) }
  /// The agent that keeps the engine running is installed: sharing is on,
  /// or will be by itself, whether or not the engine answers yet.
  @Published private(set) var installed = false
  /// Why an installed engine doesn't answer.
  enum Quiet { case starting, trying, stopped }
  @Published private(set) var quiet = Quiet.starting
  private var quietSince = Date()
  /// Switched off here. An engine that was still starting ends once it answers.
  private var off = false
  let files: ShareFiles
  let login: LoginAccess
  private var client: OpaquePointer?
  private var retry: Timer?
  /// The way through System Settings, beside its window.
  let guide: PermissionGuide

  init(files: ShareFiles = ShareFiles(), preview: ShareStatus? = nil, quiet: Quiet? = nil) {
    self.files = files
    login = LoginAccess(engine: files.embedded)
    guide = PermissionGuide(app: files.engine)
    defer { guide.ask = { [weak self] in self?.ask($0) } }
    if preview?.state == "setup" { setup = preview } else { status = preview }
    installed = quiet != nil || FileManager.default.fileExists(atPath: files.agent.path)
    self.quiet = quiet ?? .starting
    // Settings that can't be read are no first time: they may have said Tailscale only.
    if !everShared { settings = .first }
    else if let data = try? Data(contentsOf: files.settings),
            let saved = try? JSONDecoder().decode(ShareSettings.self, from: data) { settings = saved }
  }

  var sharing: Bool { status != nil }
  /// What the switch shows, and it can always be turned off.
  var on: Bool { sharing || installed }
  var engineInstalled: Bool { FileManager.default.fileExists(atPath: files.engine.path) }
  private func lacking(_ step: ShareStep) -> Bool {
    !step.done && (step.id == "screen" || step.id == "control" && settings.control)
  }
  /// The permissions that keep the switch off. A Mac that shared before had them.
  var needed: [ShareStep] {
    guard !on else { return [] }
    if let setup { return setup.steps.filter(lacking) }
    guard !everShared else { return [] }
    var steps = [ShareStep(id: "screen", title: T("Screen Recording"))]
    if settings.control { steps.append(ShareStep(id: "control", title: ControlAccess.title)) }
    return steps
  }
  var everShared: Bool { FileManager.default.fileExists(atPath: files.settings.path) }

  /// Watch for a running engine (it may have been started at login).
  func watch() {
    #if !UI_TEST
    dial()
    look()
    retry?.invalidate()
    retry = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { _ in
      MainActor.assumeIsolated {
        if self.client == nil { self.dial() }
        self.look()
        // macOS may have ended it to give it Screen Recording.
        if self.client == nil, let began = self.settingUp, !self.on, Date().timeIntervalSince(began) > 5 { self.setUp() }
      }
    }
    #endif
  }

  /// The truth from macOS, not from what this window last did: the agent can
  /// come and go, and its engine fail to start, while no window is open.
  func look(now: Date = Date()) {
    let installed = FileManager.default.fileExists(atPath: files.agent.path)
    if installed != self.installed { self.installed = installed; quietSince = now }
    guard installed, status == nil else {
      quietSince = now
      if quiet != .starting { quiet = .starting }
      return
    }
    let agent = LaunchAgent(files: files), long = now.timeIntervalSince(quietSince) > 15
    Task.detached {
      let loaded = agent.loaded()
      await MainActor.run {
        guard self.installed, self.status == nil else { return }
        let quiet: Quiet = !loaded ? .stopped : long ? .trying : .starting
        if quiet != self.quiet { self.quiet = quiet }
      }
    }
  }

  private func dial() {
    let context = Unmanaged.passUnretained(self).toOpaque()
    client = files.socket.path.withCString { path in
      live_share_dial(path, context) { context, text in
        let model = Unmanaged<ShareModel>.fromOpaque(context!).takeUnretainedValue()
        let line = text.map { String(cString: $0) }
        DispatchQueue.main.async {
          MainActor.assumeIsolated {
            guard let line else { model.hangup(); return }
            if model.off { return }
            if let status = try? JSONDecoder().decode(ShareStatus.self, from: Data(line.utf8)) {
              model.take(status)
            }
          }
        }
      }
    }
    if off && client != nil { send(["cmd": "stop"]) }
  }

  private func take(_ status: ShareStatus) {
    // Only while the panel that a click opened is still there.
    if let asking, asking == guide.id { ask(asking) }
    asking = nil
    if status.state == "setup" {
      if status != setup { setup = status }
      guide.missing(needed)
      return
    }
    // One that macOS doesn't let share isn't on.
    if fresh, status.viewer == nil, status.steps.contains(where: lacking) {
      turnOff()
      setup = status
      setup?.state = "setup"
      return
    }
    fresh = false
    held = nil
    self.status = status
    guide.missing(missing)
  }

  func hangup() {
    if let client { live_share_hangup(client) }
    client = nil
    if off { held = nil } else if var last = status {
      // Whoever was connected or asked isn't any more.
      (last.viewer, last.controlling, last.stats) = (nil, false, "")
      (last.requests, last.news) = ([], [])
      held = last
    }
    status = nil
  }

  func send(_ command: [String: Any]) {
    guard let client, let data = try? JSONSerialization.data(withJSONObject: command),
          let text = String(data: data, encoding: .utf8) else { return }
    _ = live_share_send(client, text)
  }

  var showLoginStep: Bool {
    login.offer == true && login.available && !login.on && status?.login_possible == true && missing.isEmpty
  }

  /// Share on, once macOS allows what it needs.
  func turnOn() {
    guard needed.isEmpty else { return }
    // Starting writes the settings that everShared looks for.
    login.sharingStarted(everShared: everShared)
    start()
    fresh = true
  }

  /// Ask macOS for what sharing needs. Only the engine can, as the grants are its own.
  func setUp() {
    error = ""
    off = false
    settingUp = Date()
    do {
      let agent = LaunchAgent(files: files)
      var move = ShareMove(files: files, agent: agent)
      if move.running().isEmpty {
        try move.installEngine()
        agent.restart(["--setup"])
      }
    } catch { self.error = T("Couldn’t start sharing: \(error.localizedDescription)") }
  }

  /// A permission's button.
  func allow(_ step: ShareStep) {
    guide.show(step.id)
    if !on && client == nil { setUp() }
    ask(step.id)
  }
  /// Laminar Host asks macOS once more, so that macOS offers it by name.
  func ask(_ id: String) {
    guard client != nil else { asking = id; return }
    asking = nil
    send(["cmd": "install", "id": id])
    guide.wasAsked(id)
  }
  /// To be asked as soon as the engine is there.
  private var asking: String?

  func start() {
    error = ""
    off = false
    settingUp = nil
    do {
      var move = ShareMove(files: files, agent: LaunchAgent(files: files))
      // A Mac that already shares keeps its address and control.
      if !everShared, let existing = move.existing() { settings = existing }
      try move.run(settings)
      hangup()  // that engine was stopped; the new one answers soon
    } catch { self.error = T("Couldn’t start sharing: \(error.localizedDescription)") }
    quietSince = Date()
    quiet = .starting
    look()
  }

  /// After an update of the app, its sharing part too. Whoever uses this Mac from afar can't
  /// repair it, so if the new one doesn't answer, the one before comes back, for good.
  func renew(within: Int = 60, steady: Int = 10) {
    let new = ShareMove.version(files.embedded), old = ShareMove.version(files.engine)
    guard installed, let new, new != old, new != UserDefaults.standard.string(forKey: ShareMove.bad) else { return }
    let before = files.engine.deletingLastPathComponent().appendingPathComponent(".Laminar Host.before.app")
    try? FileManager.default.removeItem(at: before)
    guard (try? FileManager.default.copyItem(at: files.engine, to: before)) != nil else { return }
    // "unreachable" is a listener that can't get its port. That has no reason of its own in `unreachable`.
    let listens = { [self] in status != nil && status?.state != "unreachable" && unreachable == nil }, reached = listens()
    start()
    Task {
      // One that starts and falls over again and again isn't running either, nor one that no device can reach any more.
      var up = 0
      for _ in 0..<within where up < steady {
        try? await Task.sleep(for: .seconds(1))
        up = status != nil && error.isEmpty && (listens() || !reached) ? up + 1 : 0
      }
      if up < steady, installed {
        UserDefaults.standard.set(new, forKey: ShareMove.bad)
        ShareMove(files: files, agent: LaunchAgent(files: files)).stop()
        if (try? FileManager.default.replaceItemAt(files.engine, withItemAt: before)) == nil {
          try? FileManager.default.moveItem(at: before, to: files.engine)  // Nothing was there any more.
        }
        for _ in 0..<5 {
          guard (try? LaunchAgent(files: files).load()) == nil else { break }
          try? await Task.sleep(for: .seconds(2))  // launchd may still be letting go of the other one.
        }
        // Whatever is in its place, the one before stays beside it if it didn't get there.
        if ShareMove.version(files.engine) != old { return }
      }
      try? FileManager.default.removeItem(at: before)
    }
  }

  /// Listen on this network too, or not. The engine restarts with it, so a
  /// viewer that is connected reconnects.
  func setLan(_ on: Bool) {
    guard settings.lan != on else { return }
    settings.choose(lan: on, moved: status?.waiting == "address")
    applySettings()
  }

  func setPage(_ on: Bool) {
    guard settings.page != on else { return }
    settings.page = on
    applySettings()
  }

  private func applySettings() {
    guard !on else { return start() }
    // Kept for the next start. Before the first time there is no file: it would say that this Mac has shared.
    guard everShared, let data = try? JSONEncoder().encode(settings) else { return }
    try? data.write(to: files.settings, options: .atomic)
  }

  func turnOff() {
    error = ""
    off = true
    (settingUp, fresh) = (nil, false)
    guide.end()
    let removed = LaunchAgent(files: files).remove()
    if !removed { error = T("Couldn’t remove Laminar’s login item. Sharing may start again automatically.") }
    send(["cmd": "stop"])
    hangup()
    look()
    // A second engine, one that waited for the first one's port, would share from now on.
    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [self] in
      guard off else { return }
      for engine in ShareMove(files: files, agent: LaunchAgent(files: files)).running() { kill(engine.pid, SIGTERM) }
    }
  }

  /// The menu-bar style one-line state for the sidebar row.
  var summary: String {
    guard let status else {
      guard installed else { return T("Not sharing") }
      return switch quiet {
      case .starting: T("Starting…")
      case .trying: T("Not running yet")
      case .stopped: T("Stopped")
      }
    }
    if let viewer = status.viewer { return T("Sharing with \(viewer)") }
    return unreachable != nil ? T("Unreachable") : missing.contains { !$0.optional } ? T("Needs attention") : T("Sharing")
  }
  /// The permissions still to be given. They are on top of the page until they are.
  var missing: [ShareStep] { shown?.steps.filter { !$0.done && (!$0.optional || $0.id == "control") } ?? [] }
  /// Why no viewer can reach this Mac, or nil when one can.
  var unreachable: String? {
    guard let status, status.viewer == nil, status.addresses.isEmpty else { return nil }
    return switch status.waiting {
    case "tailscale": T("No device can connect yet. Start Tailscale, or share on local networks below.")
    case "network", "public": T("No device can connect yet: this Mac isn’t on a network.")
    case "address": kept.map { T("This Mac no longer has the address \($0). Start Tailscale, or share on local networks below.") }
      ?? T("This Mac’s saved address is no longer available. Start Tailscale, or share on local networks below.")
    case "local": T("Only this Mac can connect.")
    default: nil
    }
  }
  /// What was set but isn’t used, though viewers can reach this Mac.
  var note: String? {
    guard let status, status.viewer == nil, !status.addresses.isEmpty, status.waiting == "address" else { return nil }
    return kept.map { T("This Mac no longer has the address \($0). If a device can’t connect, use an address below.") }
      ?? T("This Mac’s saved address is no longer available. If a device can’t connect, use an address below.")
  }
  private var kept: String? { settings.bind.hasPrefix("auto:") ? nil : String(settings.bind.prefix { $0 != ":" }) }
  /// The line under the switch.
  var line: String {
    guard let status else {
      guard installed else {
        return needed.isEmpty ? T("See and use this Mac from your other devices.") : T("Give Laminar permission in macOS first.")
      }
      return switch quiet {
      case .starting: T("Starting…")
      case .trying: T("Not running yet. macOS will keep trying.")
      case .stopped: T("Sharing is stopped until you sign in again. Turn it off and back on to start it now.")
      }
    }
    if let viewer = status.viewer { return status.stats.isEmpty ? viewer : "\(viewer) · \(status.stats)" }
    if let unreachable { return unreachable }
    if let first = missing.first {
      return first.id == "control" ? T("Your devices can see this Mac’s screen but can’t fully control it yet.") : T("Your devices can’t see this Mac’s screen yet.")
    }
    return note ?? T("No device connected")
  }
  var linkState: LinkState {
    guard let status else { return installed && quiet == .starting ? .connecting : .asleep }
    if unreachable != nil { return .lost }
    return switch status.state {
    case "streaming": .streaming
    case "connecting": .connecting
    case "unreachable": .lost
    default: .ready
    }
  }
}

struct ThisMacRow: View {
  @ObservedObject var share: ShareModel
  // Selected, its line under the name turns light like a computer's: teal on the blue selection can't be read.
  @Environment(\.backgroundProminence) private var prominence
  var body: some View {
    HStack(spacing: 10) {
      // A computer like the others, with a teal dot while it's shared.
      Image(systemName: "laptopcomputer").font(.system(size: 17)).foregroundStyle(.secondary)
        .frame(width: 26, height: 22)
        .overlay(alignment: .bottomTrailing) {
          if share.sharing {
            Circle().fill(Color.live).frame(width: 8, height: 8)
              .overlay(Circle().strokeBorder(.background, lineWidth: 1.5)).offset(x: 1, y: 1)
          }
        }
      VStack(alignment: .leading, spacing: 1) {
        Text(T("This Mac"))
        Text(share.summary).font(.subheadline)
          .foregroundStyle(share.sharing && prominence != .increased ? Color.live : .secondary)
      }.lineLimit(1)
    }.padding(.vertical, 3)
  }
}

struct SharePage: View {
  @ObservedObject var share: ShareModel
  @ObservedObject var guide: PermissionGuide
  @ObservedObject var login: LoginAccess
  @State private var removal: ShareDevice?
  @State private var width: CGFloat = 0
  /// The other addresses and the choice of network, behind More.
  @State var more: Bool
  init(share: ShareModel, more: Bool = false) {
    (self.share, guide, login) = (share, share.guide, share.login)
    _more = State(initialValue: more)
  }
  private var on: Binding<Bool> {
    Binding(get: { share.on }) { $0 ? share.turnOn() : share.turnOff() }
  }
  // The Windows app's This PC page has the same parts in the same order.
  var body: some View {
    Form {
      Section { header }
      if share.showLoginStep { loginStep }
      if let status = share.shown {
        Group {
          now(status)
          if !share.missing.isEmpty { Section { ForEach(share.missing) { row($0) } } }
          reach(status)
          devices(status)
        }.disabled(!share.sharing)  // nobody hears it while the engine restarts
      } else {
        off
      }
      if let status = share.shown {
        Section(T("This Mac")) {
          Toggle(T("Share sound"), isOn: Binding(get: { status.audio }) { share.send(["cmd": "audio", "on": $0]) })
          if !share.showLoginStep { loginSwitch(status) }  // one question at a time
          ForEach(status.steps.filter { !$0.done && !share.missing.contains($0) }) { row($0) }
          dictation(status.dictation)
          ready(status.steps.filter(\.done))
        }.disabled(!share.sharing)
      } else if login.on || login.shown {
        Section(T("This Mac")) { loginSwitch(nil) }
      } else if !login.error.isEmpty {
        Text(login.error).foregroundStyle(Color.lostText)
      }
      allowedWithCode
    }
    .formStyle(.grouped)
    .onAppear { login.appear() }
    .onChange(of: share.shown != nil) { login.refresh() }
    .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in login.refresh() }
    .contentMargins(.horizontal, max(20, (width - 560) / 2), for: .scrollContent)
    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    .scrollEdgeEffectStyle(.soft, for: .top)
    .confirmationDialog(T("Remove \(removal?.name ?? "")?"),
      isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
      titleVisibility: .visible, presenting: removal
    ) { device in
      let added = device.added ?? []
      Button(added.isEmpty ? T("Remove") : T("Remove all"), role: .destructive) { unpair(device) }
      if !added.isEmpty {
        Button(T("Only \(device.name)"), role: .destructive) { unpair(device, only: true) }
      }
    } message: { device in
      let added = device.added ?? []
      Text(added.isEmpty ? T("This device will have to pair again to connect.")
        : T("Remove all also removes devices paired using \(device.name): \(added.formatted(.list(type: .and)))."))
    }
    .alert(T("Still allowed to sign in to this Mac"), isPresented: $login.still) {
      Button(T("OK")) {}
    } message: {
      if let devices = login.devices {
        Text(T("This list is separate from paired devices. The device you removed may be listed below under another name.") + "\n\n" + devices.map(\.name).joined(separator: "\n"))
      }
    }
  }

  private func unpair(_ device: ShareDevice, only: Bool = false) {
    share.send(["cmd": "remove", "id": device.id, "only": only])
    login.refresh(afterUnpairing: true)
  }

  private var header: some View {
    HStack(spacing: 14) {
      FlowMark(state: share.linkState, height: 28)
      VStack(alignment: .leading, spacing: 2) {
        Text(T("Share this Mac")).font(.title3.weight(.semibold))
        Text(share.line).font(.callout).foregroundStyle(share.status?.viewer != nil ? Color.live : .secondary)
        if !share.error.isEmpty { Text(share.error).font(.callout).foregroundStyle(Color.lostText) }
      }.fixedSize(horizontal: false, vertical: true)
      // Not a Spacer: with one, a line that just fits was measured over and over, and the app hung.
      .frame(maxWidth: .infinity, alignment: .leading)
      Toggle(T("Share this Mac"), isOn: on).labelsHidden().toggleStyle(.switch).controlSize(.large)
        .disabled(!share.needed.isEmpty)
    }.padding(.vertical, 6)
  }

  @ViewBuilder private var off: some View {
    if !share.on {
      if !share.needed.isEmpty {
        Section(T("Needed to share this Mac")) { ForEach(share.needed) { row($0) } }
      }
      Section {
        ready(share.setup?.steps.filter(\.done) ?? [])
      } footer: {
        Text(T("If macOS asks about your local network, choose Allow so your devices can find this Mac. Only devices you pair can connect."))
      }
    }
  }

  /// What is going on, or waits for an answer.
  @ViewBuilder private func now(_ status: ShareStatus) -> some View {
    if let viewer = status.viewer {
      Section {
        LabeledContent {
          Button(T("Disconnect")) { share.send(["cmd": "disconnect"]) }
        } label: {
          Text(status.controlling ? T("\(viewer) is in control") : T("\(viewer) is watching"))
        }
      }
    }
    if !status.news.isEmpty {
      Section { LetInCard(news: status.news) { share.send(["cmd": "seen"]) }.padding(.vertical, 8) }
    }
    if let ask = status.requests.first {
      Section {
        AskCard(request: ask, wait: status.request_wait,
                type: { share.send(["cmd": "type_code", "id": ask.id, "code": $0]) },
                decline: { share.send(["cmd": "decline", "id": ask.id]) })
          .id("\(ask.id) \(ask.again)").padding(.vertical, 8)
      }
    }
  }

  /// Where viewers can reach this Mac: the first address, and the rest behind More.
  @ViewBuilder private func reach(_ status: ShareStatus) -> some View {
    let all = status.addresses.flatMap { at in
      [at.name, at.address].filter { !$0.isEmpty }.map { (via: at.via == "tailscale" ? T("Over Tailscale") : T("On this network"), text: $0) }
    }
    // Something to choose or to know about there: no need to look for it.
    let open = more || ["tailscale", "public", "address"].contains(status.waiting)
    Section {
      if let first = all.first {
        LabeledContent {
          HStack(spacing: 14) {
            Copyable(text: first.text)
            if open == more {
              Button(more ? T("Less") : T("More")) { more.toggle() }.buttonStyle(.borderless)
            }
          }
        } label: {
          Text(T("This Mac’s address"))
        }
      }
      if open {
        ForEach(Array(all.dropFirst().enumerated()), id: \.offset) { _, at in
          LabeledContent(at.via) { Copyable(text: at.text) }
        }
        network
      }
      Toggle(isOn: Binding(get: { status.allow_pairing }) { share.send(["cmd": "allow_pairing", "on": $0]) }) {
        Text(T("Let new devices pair"))
        if status.allow_pairing { Text(T("To pair a new device, type its code here or allow it on a paired phone.")) }
      }
      let page = share.settings.page ? status.page : nil
      Toggle(isOn: Binding(get: { share.settings.page }) { share.setPage($0) }) {
        Text(T("Use this Mac from a browser"))
        if let note = page?.note, !note.isEmpty { Text(note) }
      }
      if let page {
        if !page.url.isEmpty {
          LabeledContent(T("Web address")) { Copyable(text: page.url) }
        } else if !page.why.isEmpty, page.link.hasPrefix("https://"),
                  let link = URL(string: page.link), link.host?.isEmpty == false {
          Button(T("Open Tailscale settings")) { NSWorkspace.shared.open(link) }
        }
      }
    }
  }

  @ViewBuilder private var network: some View {
    if share.settings.bind.hasPrefix("100.") || share.settings.bind.hasPrefix("auto:")
      || share.status?.waiting == "address" {
      Picker(selection: Binding(get: { share.settings.lan }) { share.setLan($0) }) {
        Text(T("Tailscale only")).tag(false)
        Text(T("Tailscale and local networks")).tag(true)
      } label: {
        Text(T("Share on"))
        if share.settings.lan { Text(Self.lanNote) }
      }
    } else {
      LabeledContent {
        Text(T("Local networks"))
      } label: {
        Text(T("Share on"))
        if share.settings.lan { Text(Self.lanNote) }
      }
    }
  }
  private static let lanNote = T("Includes public Wi-Fi. Others can see this Mac’s name but can’t connect without pairing.")

  @ViewBuilder private func devices(_ status: ShareStatus) -> some View {
    Section(T("Paired devices")) {
      if status.devices.isEmpty {
        Text(T("None yet. Open Laminar on another device and choose this Mac."))
          .foregroundStyle(.secondary)
      }
      ForEach(status.devices) { device in
        LabeledContent {
          HStack(spacing: 12) {
            Text(seen(device)).foregroundStyle(device.live ? Color.live : .secondary)
            Button(T("Remove"), role: .destructive) { removal = device }.buttonStyle(.borderless)
              .foregroundStyle(Color.lostText)
          }
        } label: { Text(device.name) }
      }
    }
  }

  private var loginNote: String {
    var note = T("Paired devices can see account names and restart this Mac; accounts with a password still need it.")
    if login.fileVault { note += " " + T("With FileVault on, sign in at this Mac once after a restart.") }
    return note
  }

  private var loginStep: some View {
    Section(T("Sign in remotely?")) {
      VStack(alignment: .leading, spacing: 10) {
        Text(T("Connect to this Mac from your paired devices even when no one is signed in. They can see account names and restart it; accounts with a password still need it."))
          .fixedSize(horizontal: false, vertical: true)
        HStack(spacing: 14) {
          Button(T("Not now")) { login.dismiss() }.buttonStyle(.borderless)
          Button(T("Turn on…")) { login.run(.set(true)) }
        }.frame(maxWidth: .infinity, alignment: .trailing)
      }.padding(.vertical, 4)
    }.disabled(login.busy)
  }

  @ViewBuilder private func loginSwitch(_ status: ShareStatus?) -> some View {
    Toggle(isOn: Binding(get: { login.shown }, set: { login.run(.set($0)) })) {
      Text(T("Sign in remotely"))
      if let status {
        Text(status.login_possible ? loginNote : T("Other devices can only watch. Let them control this Mac first."))
          .fixedSize(horizontal: false, vertical: true)
        if login.shown, !status.login_pending.isEmpty {
          let names = status.login_pending.formatted(.list(type: .and))
          Text(status.login_pending.count == 1
            ? T("Connect once from \(names) so it can sign in remotely.")
            : T("Connect once from each of these so they can sign in remotely: \(names)."))
            .fixedSize(horizontal: false, vertical: true)
        }
      } else {
        Text(T("Sharing is off, but paired devices can still reach this Mac’s login window."))
      }
    }.disabled(login.busy || (!login.on && (status?.login_possible == false || !login.available)))  // off always works
    if !login.error.isEmpty { Text(login.error).foregroundStyle(Color.lostText) }
    if login.on && login.old {
      LabeledContent(T("An update is ready")) {
        Button(T("Update")) { login.run(.update) }
      }.disabled(login.busy)
    }
  }

  @ViewBuilder private var allowedWithCode: some View {
    if login.devices?.isEmpty != true {
      Section(T("Allowed with a code")) {
        if let devices = login.devices {
          Text(T("Turning on Sign in remotely replaces this list.")).foregroundStyle(.secondary)
          ForEach(devices) { device in
            LabeledContent {
              Button(T("Remove"), role: .destructive) { login.run(.remove(device.id)) }
                .buttonStyle(.borderless).foregroundStyle(Color.lostText)
            } label: { Text(device.name) }
          }
        } else {
          Text(T("Can’t read the list of allowed devices")).foregroundStyle(Color.lostText)
        }
      }.disabled(login.busy)
    }
  }

  /// Optional: speech from a viewer typed here. Off until turned on, which
  /// downloads the speech model. Its size and license are said before that.
  @ViewBuilder private func dictation(_ d: ShareDictation) -> some View {
    let size = d.total > 0 ? ShareDictation.megabytes(d.total) : T("\(541) MB")
    let loading = d.state == "downloading"
    LabeledContent {
      HStack(spacing: 12) {
        if d.have > 0 && !loading && d.state != "ready" {
          Button(T("Remove")) { share.send(["cmd": "dictation", "action": 3]) }.buttonStyle(.borderless)
            .foregroundStyle(Color.lostText).help(T("Delete the speech model from this Mac"))
        }
        Toggle(T("Dictation from other devices"), isOn: Binding(get: { loading || d.state == "ready" }) {
          share.send(["cmd": "dictation", "action": $0 ? 1 : 2])
        }).labelsHidden().toggleStyle(.switch).controlSize(.mini)
      }
    } label: {
      Text(T("Dictation from other devices"))
      switch d.state {
      case "downloading":
        VStack(alignment: .leading, spacing: 6) {
          Text(T("Downloading speech model: \(ShareDictation.megabytes(d.have)) of \(size)")).monospacedDigit()
          ProgressView(value: Double(d.have), total: Double(max(d.total, 1))).progressViewStyle(.linear)
        }
      case "ready":
        Text(T("Your speech is turned into text on this Mac. Laminar never saves recordings."))
      case "failed":
        Text(d.why.isEmpty
          ? T("Couldn’t download the speech model.") + " " + T("Turn dictation on to try again.")
          : said(d.why)).foregroundStyle(Color.lostText)
      default:
        if d.total > 0 && d.have >= d.total {
          Text(T("The speech model is still on this Mac (\(size))."))
        } else {
          Text(styled(T("Downloads NVIDIA’s \(size) speech model ([license](\(ShareDictation.licence))).")))
        }
      }
    }
  }

  /// Everything that is done, in one line.
  @ViewBuilder private func ready(_ done: [ShareStep]) -> some View {
    if !done.isEmpty {
      LabeledContent {
        Image(systemName: "checkmark").foregroundStyle(.secondary).accessibilityLabel(T("Done"))
      } label: {
        Text(T("Already set up"))
        Text(done.map { $0.id == "control" ? ControlAccess.title : $0.title }.formatted(.list(type: .and)))
      }
    }
  }

  private func seen(_ device: ShareDevice) -> String {
    if device.live { return T("Connected") }
    guard let seconds = device.last_seen else { return T("Not connected yet") }
    return Date(timeIntervalSince1970: TimeInterval(seconds)).formatted(.relative(presentation: .named))
  }

  /// One thing sharing uses here that isn't there yet, and the button that gets it.
  private func row(_ step: ShareStep) -> some View {
    LabeledContent {
      if step.id == "mic" {
        // The engine installs it; macOS asks for an administrator password.
        Button(T("Set up…")) { share.send(["cmd": "install", "id": "mic"]) }
      } else if guide.id == step.id {
        Button(T("Open System Settings")) { NSWorkspace.shared.open(PermissionGuide.page(step.id)) }
      } else if step == (share.on ? share.missing : share.needed).first {
        Button(T("Allow…")) { share.allow(step) }.buttonStyle(.borderedProminent)
      } else {
        Button(T("Allow…")) { share.allow(step) }
      }
    } label: {
      Text(step.id == "control" ? ControlAccess.title : step.title)
      if step.id == "mic" { Text(T("Lets apps on this Mac use another device’s microphone.")) }
      if step.id == "screen" {
        Text(T("Lets your devices see the screen."))
      }
      if step.id == "control" {
        Text(T("Lets your devices use the mouse and keyboard."))
      }
      if guide.id == step.id { Text(T("Continue in System Settings.")).foregroundStyle(Color.live) }
    }
  }
}

struct Copyable: View {
  let text: String
  @State private var copied = false
  var body: some View {
    HStack(spacing: 6) {
      Text(text).monospacedDigit().textSelection(.enabled).foregroundStyle(.primary)
      Button {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copied = true
        Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
      } label: {
        Image(systemName: copied ? "checkmark" : "doc.on.doc").frame(width: 16)
      }.buttonStyle(.borderless).help(T("Copy")).accessibilityLabel(copied ? T("Copied") : T("Copy \(text)"))
    }
  }
}

// MARK: Moving to the app

/// How the engine is kept running: a user launch agent, or a stand-in in tests.
protocol ShareAgent {
  func write(_ arguments: [String]) throws
  func load() throws
  /// Let go of the engine, so that stopping it doesn't start it again.
  func unload()
  /// False if it is still there: it would start the engine again.
  @discardableResult func remove() -> Bool
  /// Start an engine the way it was started before, for when loading fails.
  func restart(_ arguments: [String])
}

/// Switching on sharing, also on a Mac whose engine was started another way,
/// such as by a script. The order makes running it twice, or stopping at
/// any point, safe:
///   1. Copy the engine this app carries to its fixed path, only if it
///      differs, staged and swapped in whole. A running engine keeps going.
///   2. Write the settings and the agent, not yet loaded.
///   3. Unload the agent if it runs, or it would start the engine it had
///      again. Stop the engine, then load the agent. If that
///      fails, start the old engine again with its own arguments.
/// Stopped between stopping and loading: nothing runs until Share-on again
/// or the next login. The agent's engine is the same app at the same path,
/// so it keeps its macOS permissions and its Keychain pairings.
struct ShareMove {
  let files: ShareFiles
  let agent: ShareAgent
  var log: [String] = []

  var executable: URL { files.engine.appendingPathComponent("Contents/MacOS/laminar-host") }

  /// Engines running from the fixed path (not the guards of its sound), with their arguments.
  func running() -> [(pid: pid_t, arguments: [String])] {
    var pids = [pid_t](repeating: 0, count: 4096)
    let count = Int(proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.size)))
    var found: [(pid_t, [String])] = []
    let want = executable.resolvingSymlinksInPath().path
    for pid in pids.prefix(max(0, count)) where pid > 0 {
      var buffer = [CChar](repeating: 0, count: 4096)
      // Once a newer engine is in its place, macOS no longer knows where a running one came from, only how it was started.
      let path = proc_pidpath(pid, &buffer, UInt32(buffer.count)) > 0 ? String(cString: buffer) : Self.started(pid).path
      guard !path.isEmpty, URL(fileURLWithPath: path).resolvingSymlinksInPath().path == want else { continue }
      let arguments = Self.started(pid).arguments
      if arguments != ["--speaker-guard"], arguments != ["--input-guard"] { found.append((pid, arguments)) }
    }
    return found
  }

  /// The program a process was started from and its arguments after argv[0], from KERN_PROCARGS2.
  static func started(_ pid: pid_t) -> (path: String, arguments: [String]) {
    var mib: [Int32] = [CTL_KERN, KERN_PROCARGS2, pid]
    var size = 0
    guard sysctl(&mib, 3, nil, &size, nil, 0) == 0, size > 4 else { return ("", []) }
    var buffer = [UInt8](repeating: 0, count: size)
    guard sysctl(&mib, 3, &buffer, &size, nil, 0) == 0 else { return ("", []) }
    let argc = Int(buffer.withUnsafeBytes { $0.load(as: Int32.self) })
    var words: [String] = []
    var i = 4
    while i < size && buffer[i] != 0 { i += 1 }
    let path = String(decoding: buffer[4..<i], as: UTF8.self)
    while i < size && buffer[i] == 0 { i += 1 }        // padding
    while i < size && words.count < argc {
      let start = i
      while i < size && buffer[i] != 0 { i += 1 }
      words.append(String(decoding: buffer[start..<i], as: UTF8.self))
      i += 1
    }
    return (path, Array(words.dropFirst()))
  }

  static func settings(from arguments: [String]) -> ShareSettings? {
    guard let at = arguments.firstIndex(of: "--bind"), at + 1 < arguments.count else { return nil }
    return ShareSettings(bind: arguments[at + 1], control: !arguments.contains("--view-only"),
                         lan: arguments.contains("--lan"), page: arguments.contains("--page"))
  }

  /// The running engine's choices, for a Mac that shares without the app.
  func existing() -> ShareSettings? { running().lazy.compactMap { Self.settings(from: $0.arguments) }.first }

  /// Unloading the agent ends only the `open` that waits for the engine, not the engine.
  @discardableResult func stop() -> [(pid: pid_t, arguments: [String])] {
    let old = running()
    agent.unload()
    for engine in old { kill(engine.pid, SIGTERM) }
    for _ in 0..<50 where !running().isEmpty { usleep(100_000) }
    for engine in running() { kill(engine.pid, SIGKILL) }
    return old
  }

  mutating func run(_ settings: ShareSettings) throws {
    let fm = FileManager.default
    try fm.createDirectory(at: files.support, withIntermediateDirectories: true)
    try installEngine()
    let data = try JSONEncoder().encode(settings)
    try data.write(to: files.settings, options: .atomic)
    try agent.write(settings.arguments)
    log.append("agent written")
    let old = stop()
    log.append("old engine stopped (\(old.count))")
    do {
      try agent.load()
      log.append("agent loaded")
    } catch {
      if let first = old.first {
        agent.restart(first.arguments)
        log.append("old engine started again")
      }
      throw error
    }
  }

  /// Read from the file: a Bundle keeps what it read first, also after the app there was replaced.
  static func version(_ url: URL) -> String? {
    let app = NSDictionary(contentsOf: url.appendingPathComponent("Contents/Info.plist"))
    return (app?["LaminarBuild"] as? String).map { "\(app?["CFBundleIdentifier"] ?? "") \($0)" }
  }

  /// Where the version is kept that `renew` had to take back.
  static let bad = "engineThatDidNotStart"

  /// Copy the engine this app carries over the fixed-path one, only when it
  /// differs. Same path and signature: macOS keeps its grants.
  mutating func installEngine() throws {
    let fm = FileManager.default
    guard fm.fileExists(atPath: files.embedded.path) else {
      if fm.fileExists(atPath: files.engine.path) { log.append("engine kept (none embedded)"); return }
      throw CocoaError(.fileNoSuchFile)
    }
    if fm.fileExists(atPath: files.engine.path) && Self.version(files.engine) == Self.version(files.embedded) {
      log.append("engine already current"); return
    }
    // One that didn't start here isn't tried again, also not when sharing is turned off and on (`renew`).
    if Self.version(files.engine) != nil, Self.version(files.embedded) == UserDefaults.standard.string(forKey: Self.bad) {
      log.append("engine kept (the new one didn't start)"); return
    }
    try fm.createDirectory(at: files.engine.deletingLastPathComponent(), withIntermediateDirectories: true)
    let staged = files.engine.deletingLastPathComponent().appendingPathComponent(".Laminar Host.new.app")
    try? fm.removeItem(at: staged)
    try fm.copyItem(at: files.embedded, to: staged)
    if fm.fileExists(atPath: files.engine.path) { _ = try fm.replaceItemAt(files.engine, withItemAt: staged) }
    else { try fm.moveItem(at: staged, to: files.engine) }
    log.append("engine installed")
  }
}

/// A user launch agent starts the engine at login and after a crash.
struct LaunchAgent: ShareAgent {
  let files: ShareFiles
  /// The first is what a build of your own has, the second the download. Both share one engine, so one replaces the other.
  static let labels = ["in.kix.laminar.share", "com.dreambard.laminar.share"]
  static let label = Bundle.main.bundleIdentifier == "com.dreambard.laminar" ? labels[1] : labels[0]
  static let other = labels.first { $0 != label }!
  var domain: String { "gui/\(getuid())" }

  func write(_ arguments: [String]) throws {
    try FileManager.default.createDirectory(at: files.logs, withIntermediateDirectories: true)
    var environment = ["LAMINAR_THROUGH_OPEN": files.logs.path]
    if ProcessInfo.processInfo.environment["LAMINAR_SHARE_HOME"] != nil {
      environment["LAMINAR_SHARE_SOCK"] = files.socket.path
    }
    let plist: [String: Any] = [
      "Label": Self.label, // English
      // Login Items and macOS's notice show this app's name, which only
      // works if the program below is signed by the same team as the app.
      "AssociatedBundleIdentifiers": [Bundle.main.bundleIdentifier ?? "in.kix.laminar.live"],
      // The environment has the engine start itself again through `open -W`,
      // as hosts/mac/desktop.sh does, so macOS attributes Screen Recording
      // to the engine app; -W keeps launchd's
      // KeepAlive tied to the engine's life. It says 0 however the engine
      // ended, a crash included, so launchd can't tell them apart: always
      // start it again. Whoever ends it for good unloads the agent first
      // (`turnOff`, and the engine's own Quit).
      // An engine from before this runs with these arguments as it is.
      "ProgramArguments": [files.engine.appendingPathComponent("Contents/MacOS/laminar-host").path] + arguments,
      "EnvironmentVariables": environment,
      "StandardOutPath": files.logs.appendingPathComponent("host.out").path,
      "StandardErrorPath": files.logs.appendingPathComponent("host.err").path,
      "RunAtLoad": true,
      "KeepAlive": true,
      "ProcessType": "Interactive", // English
    ]
    try FileManager.default.createDirectory(at: files.agent.deletingLastPathComponent(), withIntermediateDirectories: true)
    try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
      .write(to: files.agent, options: .atomic)
  }

  func load() throws {
    unload()
    let fm = FileManager.default
    guard launchctl(["bootstrap", domain, files.agent.path]) == 0 else {
      // The other one stays for the next login; `ShareMove.run` starts its engine again until then.
      if fm.fileExists(atPath: files.otherAgent.path) { try? fm.removeItem(at: files.agent) }
      throw CocoaError(.executableLoad)
    }
    try? fm.removeItem(at: files.otherAgent)
  }

  func unload() { for label in Self.labels { launchctl(["bootout", "\(domain)/\(label)"]) } }

  @discardableResult func remove() -> Bool {
    unload()
    for file in [files.agent, files.otherAgent] { try? FileManager.default.removeItem(at: file) }
    return ![files.agent, files.otherAgent].contains { FileManager.default.fileExists(atPath: $0.path) }
  }

  /// launchd keeps the engine running, as opposed to only at the next login.
  func loaded() -> Bool { launchctl(["print", "\(domain)/\(Self.label)"]) == 0 }

  func restart(_ arguments: [String]) {
    #if !UI_TEST
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/bin/open")
    p.arguments = ["-n", files.engine.path, "--args"] + arguments
    try? p.run()
    #endif
  }

  @discardableResult
  private func launchctl(_ args: [String]) -> Int32 {
    #if UI_TEST
    return 0
    #else
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/bin/launchctl")
    p.arguments = args
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    guard (try? p.run()) != nil else { return -1 }
    p.waitUntilExit()
    return p.terminationStatus
    #endif
  }
}
#endif
