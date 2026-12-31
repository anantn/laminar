import Network
#if os(iOS)
import GameController
#endif
import Security
import SwiftUI

/// The App Store wants it in the app too, not only on the app's page there.
let privacyPolicy = "laminardesktop.org/privacy" // English

enum FullScreenStyle: String, Codable, CaseIterable {
  case borderless, macOS
  var saved: Self? { self == .borderless ? nil : self }
  #if os(macOS)
  var name: String { self == .borderless ? T("Borderless") : T("macOS full screen") }
  var short: String { self == .borderless ? name : T("macOS") }
  var line: String {
    self == .borderless ? T("Fills the whole screen and stays on this desktop.")
      : T("Opens on its own desktop so you can swipe between desktops.")
  }
  #endif
}

// A connection gets its own copy. Reconnecting reuses it, while saving
// authenticated metadata leaves the computer's defaults alone.
struct ConnectionChoice: Equatable {
  enum Screen: UInt32 { case separate = 0, host = 1, viewerOnly = 2 }
  /// A Screen choice: with several monitors, each is one for "its own screen".
  struct Shown: Hashable {
    var screen: Screen
    var monitor = ""
  }
  var shown = Shown(screen: Screen(rawValue: live_default_screen()) ?? .viewerOnly)
  var screen: Screen {
    get { shown.screen }
    set { shown = Shown(screen: newValue) }
  }
  var mute = true
  // Remote desktop width (0 = match the window) and bandwidth cap in Mb/s (0 = automatic).
  var size = 0
  var limit = Bandwidth.standard
  // The launcher to open there on connecting, empty for the desktop.
  var startIn = ""
  var fullScreenStyle = FullScreenStyle.borderless

  func apply(to handle: OpaquePointer, settings: inout LiveSettings) {
    settings.pc_screen = screen.rawValue
    _ = live_speakers(handle, mute ? 0 : 1)
    live_start_in(handle, startIn)
    live_show_monitor(handle, shown.monitor)
  }
}

// The account never follows a DNS answer. Only the connection destination
// changes, and the original Keychain pin must still authenticate it.
struct Computer: Codable, Identifiable {
  var id: String
  var address: String
  var name = ""
  var nickname = ""
  var route = ""
  // Other addresses this computer has answered on (home network, tailnet),
  // tried after `address`, which stays the one it was paired on.
  var worked: [String]?
  // Found nearby just now; tried first, never saved over `address`.
  var announced: String?
  /// Where to dial, in order: the address found nearby, the paired one,
  /// then every other that has worked. The pin proves it's the same computer
  /// whichever answers.
  var candidates: [String] {
    var seen = Set<String>()
    return ([announced].compactMap { $0 } + [address] + (worked ?? []))
      .filter { !$0.isEmpty && seen.insert(Self.endpoint($0)).inserted }
  }
  var stun = ""
  var rendezvous = ""
  var pinID: String?
  // Missing in saved computers from before the Windows display selector.
  var windows: Bool?
  // Learnt on connecting, like `windows`; nil until then.
  var mac: Bool?
  // The screen choices the computer said it offers when last connected
  // (live_screens: 1 separate display, 2 its own screen, 4 viewer only).
  var screens: Int?
  /// The screen choices offered, in order; all three when it hasn't said.
  var offered: [ConnectionChoice.Screen] {
    let bits = (screens ?? 0) & 7 == 0 ? 7 : (screens ?? 0) & 7
    return [.separate, .host, .viewerOnly].filter { bits & (1 << $0.rawValue) != 0 }
  }
  // Its own monitors then (live_monitor_list), the main one first, and the id of
  // the one to show; nil for the main one.
  struct Monitor: Codable, Hashable { var id: String, name: String }
  var monitors: [Monitor]?
  var monitor: String?
  /// The Screen choices in the words and order every viewer has (live_screen_choices):
  /// each monitor by name when there are several. `line` says what it does.
  struct ScreenChoice: Hashable { let shown: ConnectionChoice.Shown, name: String, short: String, line: String }
  func screenChoices(_ computer: String) -> [ScreenChoice] {
    struct Word: Decodable {
      let name: String, value: UInt32, short: String, line: String
      init(from decoder: Decoder) throws {
        var all = try decoder.unkeyedContainer()
        (name, value) = (try all.decode(String.self), try all.decode(UInt32.self))
        (short, line) = (try all.decode(String.self), try all.decode(String.self))
      }
    }
    let own = monitors ?? []
    let names = (try? JSONEncoder().encode(own.map(\.name))) ?? Data("[]".utf8)
    var text = [CChar](repeating: 0, count: 8192)
    guard live_screen_choices(UInt32(screens ?? 0) & 7, String(decoding: names, as: UTF8.self), computer, &text, text.count) > 0,
      let words = try? JSONDecoder().decode([Word].self, from: Data(String(cString: text).utf8)) else { return [] }
    return words.compactMap { word in
      let at = Int(word.value) - 16
      let shown = at < 0 ? ConnectionChoice.Screen(rawValue: word.value).map { ConnectionChoice.Shown(screen: $0) }
        : own.indices.contains(at) ? .init(screen: .host, monitor: own[at].id) : nil
      return shown.map { ScreenChoice(shown: $0, name: word.name, short: word.short, line: word.line) }
    }
  }
  var choices: [ConnectionChoice.Shown] { screenChoices("").map(\.shown) }
  /// The one of `choices` it stands for: the main monitor when the one chosen is gone.
  func settled(_ shown: ConnectionChoice.Shown) -> ConnectionChoice.Shown {
    choices.contains(shown) ? shown : choices.first { $0.screen == shown.screen } ?? ConnectionChoice.Shown(screen: shown.screen)
  }
  // The launchers it had when last asked (live_offer) or connected, as id and name,
  // and the id of the one to start in; nil for the desktop.
  var launchers: [[String]]?
  var startIn: String?
  // The program chosen here stays when it isn't open there: the computer opens it.
  func startable(_ offer: [[String]]?) -> [[String]]? {
    guard let offer, let startIn, startIn.hasPrefix("app:"), !offer.contains(where: { $0[0] == startIn }) else { return offer }
    return offer + (launchers ?? []).filter { $0[0] == startIn }
  }
  var pcScreen: Bool?
  var onlyPhone: Bool?
  // Set only when someone picks a separate display. Before it, a separate
  // display was saved as pcScreen and onlyPhone both false, which saving any
  // other default also wrote, so those computers move to the new default.
  var separateScreen: Bool?
  var muteSpeakers: Bool?
  var size: Int?
  var limit: Int?
  var lastConnected: Date?
  // The stream window as it was last left for this computer (Mac): full
  // screen, or its frame (NSStringFromRect).
  var fullScreen: Bool?
  var fullScreenStyle: FullScreenStyle?
  var frame: String?
  struct WindowScreen: Codable, Equatable {
    var name: String
    var bounds: CGRect
  }
  struct WindowPlace: Codable, Equatable {
    var screens: [WindowScreen]
    var frame: String?
    var full: Bool
    var zoomed = false
  }
  var windowPlaces: [WindowPlace]?
  var defaults: ConnectionChoice {
    get {
      let saved: ConnectionChoice.Screen = pcScreen == true ? .host : onlyPhone == true ? .viewerOnly
        : separateScreen == true ? .separate : ConnectionChoice().screen
      // A choice the computer doesn't offer gives way to the default, or else
      // to the first it offers (the rule every viewer shares). One that offered
      // only its own screen is asked for the choice all the same: it may have
      // been updated since, and otherwise shows its own screen anyway.
      let screen = offered == [.host] ? saved : [saved, ConnectionChoice().screen].first { offered.contains($0) } ?? offered.first ?? saved
      let start = launchers?.contains { $0[0] == startIn } == true ? startIn! : ""
      let shown = settled(.init(screen: screen, monitor: screen == .host ? monitor ?? "" : ""))
      return ConnectionChoice(shown: shown, mute: muteSpeakers ?? true, size: size ?? 0, limit: limit ?? Bandwidth.standard,
                              startIn: start, fullScreenStyle: fullScreenStyle ?? .borderless)
    }
    set {
      pcScreen = newValue.screen == .host
      onlyPhone = newValue.screen == .viewerOnly
      separateScreen = newValue.screen == .separate ? true : nil
      if !newValue.shown.monitor.isEmpty { monitor = newValue.shown.monitor }
      muteSpeakers = newValue.mute
      size = newValue.size == 0 ? nil : newValue.size
      limit = newValue.limit == Bandwidth.standard ? nil : newValue.limit
      startIn = newValue.startIn.isEmpty ? nil : newValue.startIn
      fullScreenStyle = newValue.fullScreenStyle.saved
    }
  }
  var paired: Bool { pinID != nil }
  var title: String { nickname.isEmpty ? (name.isEmpty ? address : name) : nickname }
  /// Where to dial for what someone typed: without a port, the ones a host may
  /// have are tried (`live_find`).
  static func find(_ typed: String) async -> String {
    await Task.detached {
      var text = [CChar](repeating: 0, count: 512)
      return live_find(typed, &text, text.count) > 0 ? String(cString: text) : endpoint(typed)
    }.value
  }
  /// The saved computers, nil if they can't be read. An earlier version had fields for a
  /// meeting and a STUN server: such a computer is reached by its address again.
  static func kept(_ data: Data) -> [Computer]? {
    (try? JSONDecoder().decode([Computer].self, from: data))?.map {
      var computer = $0
      (computer.stun, computer.rendezvous) = ("", "")
      return computer
    }
  }
  /// A saved address without a port is from when every Mac had this one.
  static func endpoint(_ address: String) -> String {
    address.contains(":") ? address : address + ":49761"
  }
  var destination: String {
    // Two computers can use the same rendezvous server.
    if !rendezvous.isEmpty { return rendezvous + "/" + id }
    return Self.endpoint(route.isEmpty ? address : route)
  }
  func pairing() -> LiveSettings? {
    var query = Session.key(id)
    query[kSecReturnData as String] = true
    var value: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &value) == errSecSuccess, let data = value as? Data
    else { return nil }
    return Session.credentials(data)
  }
  func probe() -> Int32 {
    if rendezvous.isEmpty { return live_reachable(destination) }
    var settings = Settings()
    if paired {
      guard let saved = pairing() else { return -1 }
      settings = saved
    }
    return live_waiting(rendezvous, address, &settings)
  }
  /// What it can start in now, without connecting. nil: no answer, or its Laminar
  /// is too old for the question, so what it said last time stands.
  func offer() async -> (launchers: [[String]], monitors: [Monitor])? {
    guard paired, rendezvous.isEmpty else { return nil }
    return await Task.detached {
      guard var settings = pairing() else { return nil }
      var text = [CChar](repeating: 0, count: 4096), monitors = text
      guard live_offer(destination, &settings, &text, &monitors, text.count) >= 0 else { return nil }
      let own = try? JSONDecoder().decode([Monitor].self, from: Data(String(cString: monitors).utf8))
      return (try? JSONDecoder().decode([[String]].self, from: Data(String(cString: text).utf8))).map { ($0, own ?? []) }
    }.value
  }
  func matches(_ service: Nearby) -> Bool {
    if let pinID { return pinID == service.id }
    return Self.endpoint(address) == service.address
  }
}

struct Nearby: Equatable {
  let id, name, address: String
}

final class Computers: NSObject, ObservableObject, NetServiceDelegate {
  @Published private(set) var saved: [Computer] = []
  @Published private var nearby: [Nearby] = []
  /// Looking for computers on this network makes the system ask once about
  /// the local network. It is asked only when someone presses Scan; after that the search runs by itself.
  enum Local { case notAsked, looking, denied }
  @Published private(set) var local: Local = UserDefaults.standard.bool(forKey: "local.asked") ? .looking : .notAsked
  @Published var problem = ""
  /// Said once, and only when the system was asked and the answer was no.
  var notice: String {
    if !problem.isEmpty { return problem }
    guard local == .denied else { return "" }
    #if os(macOS)
    return T("Laminar can’t find computers on your local network. Turn on Local Network for Laminar in System Settings.")
    #else
    return T("Laminar can’t find computers on your local network. Turn on Local Network for Laminar in Settings.")
    #endif
  }
  /// Refused right now: also what the search says while the question shows,
  /// so it counts only once the app is in front again.
  private var refused = false
  func scan() {
    #if FIXTURE && os(tvOS)
    if argument("--tv-preview") != nil { return }
    #endif
    UserDefaults.standard.set(true, forKey: "local.asked")
    local = .looking
    browser?.cancel()
    browser = nil
    browse()
  }
  /// Back from Settings, or from the system's question.
  func cameBack() {
    if local == .denied { scan() } else if refused { judge() }
  }
  private func judge() {
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
      guard let self, self.refused, self.local != .notAsked, Self.inFront else { return }
      self.local = .denied
    }
  }
  private static var inFront: Bool {
    #if os(macOS)
    NSApplication.shared.isActive
    #else
    UIApplication.shared.applicationState == .active
    #endif
  }
  @Published private var reachable: [String: Int32] = [:]
  @Published var probeMS: [String: Int] = [:]
  @Published private var checking = Set<String>()
  private let probes: OperationQueue = {
    let queue = OperationQueue()
    queue.qualityOfService = .utility
    queue.maxConcurrentOperationCount = 4
    return queue
  }()
  private var browser: NWBrowser?
  private var resolving = [NWEndpoint: NetService]()
  private var answers = [NWEndpoint: [Nearby]]()
  private var timer: Timer?
  private let defaults = UserDefaults.standard

  #if UI_TEST
  init(saved: [Computer], nearby: [Nearby], reachable: [String: Int32], local: Local = .looking) {
    self.saved = saved
    self.local = local
    self.nearby = nearby
    self.reachable = reachable
    super.init()
  }
  #endif

  override init() {
    super.init()
    #if os(macOS)
    let front = NSApplication.didBecomeActiveNotification
    #else
    let front = UIApplication.didBecomeActiveNotification
    #endif
    NotificationCenter.default.addObserver(forName: front, object: nil, queue: .main) { [weak self] _ in self?.cameBack() }
    #if FIXTURE || UI_TEST
    if let shown = argument("--local-search") { local = shown == "denied" ? .denied : shown == "ask" ? .notAsked : .looking }
    #endif
    #if FIXTURE && os(iOS) && targetEnvironment(simulator)
    if let preview = argument("--computers-preview") {
      if preview != "empty" {
        if argument("--local-search") == nil { local = .looking }
        saved = [Computer(id: "preview", address: "192.168.1.20", name: "Workshop", pinID: "demo", mac: preview.hasPrefix("mac-login"),
                          lastConnected: Calendar.current.date(bySettingHour: 0, minute: 5, second: 0, of: Date())),
                 Computer(id: "pc", address: "192.168.1.42", name: "Office PC", pinID: "demo2", windows: true, lastConnected: Date().addingTimeInterval(-90000))]
        nearby = [Nearby(id: "c", name: "Living room", address: "192.168.1.15:49761")]
        reachable = [saved[0].destination: 1, saved[1].destination: 0, nearby[0].address: 1]
      }
      return
    }
    #elseif FIXTURE && os(tvOS) && targetEnvironment(simulator)
    // Made-up computers only, whatever tests saved here before.
    if let preview = argument("--tv-preview") {
      if preview != "empty" {
        if argument("--local-search") == nil { local = .looking }
        let parts = preview.split(separator: "-")
        if parts.count == 3, parts[0] == "home", let p = Int(parts[1]), let n = Int(parts[2]),
           (0...7).contains(p), (0...7).contains(n) {
          saved = (0..<p).map { i in
            Computer(id: "paired-\(i)", address: "192.0.2.1\(i):49761", name: "Desk \(i + 1)", pinID: "demo-\(i)")
          }
          nearby = (0..<n).map { i in
            Nearby(id: "found-\(i)", name: "Office \(i + 1)", address: "192.0.2.2\(i):49761")
          }
          return
        }
        saved = [Computer(id: "studio", address: "192.168.1.20:49761", name: "Workshop", pinID: "demo"),
                 Computer(id: "desk", address: "192.168.1.42:49790", name: "Office PC", pinID: "a", windows: true),
                 Computer(id: "steam", address: "192.168.1.15:49873", name: "Living room", pinID: "c")]
        reachable = [saved[0].destination: 1, saved[1].destination: 0, saved[2].destination: 1]
      }
      return
    }
    #endif
    if let data = defaults.data(forKey: "computers") {
      let list = Computer.kept(data)
      if list == nil { Self.putAside(data, in: defaults) }
      saved = list ?? []
    } else if let address = defaults.string(forKey: "address"), !address.isEmpty {
      let old = Computer(id: Computer.endpoint(address), address: address)
      saved = [old]
    }
    #if os(macOS)
    let lost = saved.isEmpty
    #endif
    // Import every previous address, including ones other than the last used.
    var query = Session.key("")
    query.removeValue(forKey: kSecAttrAccount as String)
    query[kSecMatchLimit as String] = kSecMatchLimitAll
    query[kSecReturnAttributes as String] = true
    #if !os(macOS)
    query[kSecReturnData as String] = true
    #endif
    var result: CFTypeRef?
    let rc = SecItemCopyMatching(query as CFDictionary, &result)
    guard rc == errSecSuccess || rc == errSecItemNotFound else {
      problem = T("Couldn’t read your paired computers. Quit Laminar and open it again.")
      return
    }
    #if os(macOS)
    let known = Dictionary(saved.map { ($0.id, $0.pinID) }) { first, _ in first }
    #endif
    for i in saved.indices { saved[i].pinID = nil }
    for item in result as? [[String: Any]] ?? [] {
      guard let account = item[kSecAttrAccount as String] as? String else { continue }
      #if os(macOS)
      // A Mac refuses to give several secrets at once (errSecParam). So only
      // what isn't known yet is read, and pairings outside the list only when
      // the list itself is gone.
      guard lost || known[account] != nil else { continue }
      guard let id = (known[account] ?? nil) ?? Session.secret(account).flatMap({ Session.savedID($0) }) else { continue }
      #else
      guard let bytes = item[kSecValueData as String] as? Data, let id = Session.savedID(bytes) else { continue }
      #endif
      if let i = saved.firstIndex(where: { $0.id == account }) {
        saved[i].pinID = id
      } else {
        let address = account.hasSuffix(":49761") ? String(account.dropLast(6)) : account
        saved.append(Computer(id: account, address: address, pinID: id))
      }
    }
    persist()
  }

  /// A list that can't be read. The Keychain brings its pairings back, without names and
  /// choices, and that list is saved in its place. So the old one is kept beside it, and
  /// none kept before is written over.
  static func putAside(_ data: Data, in defaults: UserDefaults) {
    let keys = (0...).lazy.map { $0 == 0 ? "computers.bad" : "computers.bad\($0)" }
    let free = keys.first { [nil, data].contains(defaults.data(forKey: $0)) }!
    defaults.set(data, forKey: free)
  }
  private func persist() {
    defaults.set(try? JSONEncoder().encode(saved), forKey: "computers")
  }
  func save(_ computer: Computer) {
    var computer = computer
    computer.announced = nil
    if let i = saved.firstIndex(where: { $0.id == computer.id }) {
      saved[i] = computer
    } else {
      saved.append(computer)
    }
    persist()
    check()
  }
  func forget(_ computer: Computer) {
    saved.removeAll { $0.id == computer.id }
    persist()
    #if !os(tvOS)
    LockedAccess.unpair(computer.id)
    #endif
    defaults.removeObject(forKey: "mic.\(computer.id)")  // its apps may not open the microphone any more
  }
  var rows: [Computer] {
    var rows = saved.map { computer in
      var row = computer
      let matches = nearby.filter { computer.matches($0) }
      if let found = matches.first(where: { reachable[$0.address] == 1 }) ?? matches.first {
        if row.name.isEmpty { row.name = found.name }
        // Only an address seen answering: a dead one costs a 5 s dial.
        if row.route.isEmpty && row.rendezvous.isEmpty && reachable[found.address] == 1 {
          row.announced = found.address
        }
      }
      return row
    }
    var seen = Set(nearby.filter { service in saved.contains { $0.matches(service) } }.map(\.id))
    for found in nearby {
      guard seen.insert(found.id).inserted else { continue }
      // A different certificate may now live at a saved address.
      let key = rows.contains { $0.id == found.address } ? "lan-" + found.id : found.address
      rows.append(Computer(id: key, address: found.address, name: found.name))
    }
    return rows
  }

  var scanning: Bool { !checking.isEmpty }
  func availability(_ computer: Computer) -> LinkState {
    // Never Connecting: only a session connects.
    guard let up = reachable[computer.destination] else { return .unknown }
    return up == 1 ? .ready : .unreachable
  }
  /// Checks run while this is set (start() to stop()); an answer from an
  /// older round is dropped. Not the browser: it waits for the local network
  /// question, and saved computers over Tailscale need none.
  private var probing: NSObject?
  /// A computer on the home network: checking it before the local network
  /// question was asked would show the system's question by itself.
  static func onHomeNetwork(_ row: Computer) -> Bool {
    guard row.rendezvous.isEmpty else { return false }
    var host = row.route.isEmpty ? row.address : row.route
    if host.hasPrefix("[") { host = String(host.dropFirst().prefix { $0 != "]" }) }
    else if host.filter({ $0 == ":" }).count == 1 { host = String(host.prefix { $0 != ":" }) }
    host = host.lowercased()
    while host.hasSuffix(".") { host.removeLast() }
    // fc00::/7 is private, except Tailscale's own fd7a:115c:a1e0::/48.
    let tailscale = host.hasPrefix("fd7a:115c:a1e0:")
    if host.hasSuffix(".local") || host.hasPrefix("fe80:") || (host.hasPrefix("fc") || host.hasPrefix("fd")) && !tailscale { return true }
    let parts = host.split(separator: ".").compactMap { Int($0) }
    guard parts.count == 4, host.split(separator: ".").count == 4 else { return false }
    return parts[0] == 10 || parts[0] == 192 && parts[1] == 168 || parts[0] == 172 && (16...31).contains(parts[1])
      || parts[0] == 169 && parts[1] == 254
  }
  /// Before the local network question, a home-network computer is checked
  /// only if a session with it already worked: macOS and iOS let this app
  /// reach it then, so no question shows (a PC paired
  /// at its home network address, with nothing scanned before).
  static func mayCheck(_ row: Computer, asked: Bool) -> Bool {
    asked || row.lastConnected != nil || !onHomeNetwork(row)
  }
  private func check(onlyNew: Bool = false) {
    guard let round = probing else { return }
    for row in saved + nearby.map({ Computer(id: $0.id, address: $0.address) }) {
      if !Self.mayCheck(row, asked: local != .notAsked) { continue }
      let target = row.destination
      if onlyNew && reachable[target] != nil { continue }
      guard checking.insert(target).inserted else { continue }
      probes.addOperation {
        let start = DispatchTime.now().uptimeNanoseconds
        let up = row.probe()
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        DispatchQueue.main.async {
          guard self.probing === round else { return }
          self.checking.remove(target)
          // Time the existing direct TCP probe only. Rendezvous measures the server.
          if up == 1 && row.rendezvous.isEmpty {
            self.probeMS[target] = max(1, Int((elapsed + 500_000) / 1_000_000))
          } else { self.probeMS[target] = nil }
          if self.reachable[target] != up {
            self.reachable[target] = up
            self.update()
          }
        }
      }
    }
  }
  func start() {
    if browser == nil, local != .notAsked { browse() }
    guard timer == nil else { return }
    probing = NSObject()
    check()
    // The previous host may still be draining receipts and tearing down
    // its display when the list first appears.
    DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in self?.check() }
    timer = Timer.scheduledTimer(withTimeInterval: 8, repeats: true) { [weak self] _ in
      guard let self else { return }
      self.check()
      for service in self.resolving.values {
        service.stop()
        service.resolve(withTimeout: 5)
      }
    }
  }
  private func browse() {
    let search = NWBrowser(for: .bonjour(type: "_laminar._tcp", domain: "local."), using: .tcp)
    browser = search
    search.browseResultsChangedHandler = { [weak self, weak search] results, _ in
      guard let self, let search, self.browser === search else { return }
      let endpoints = Set(results.map(\.endpoint))
      for key in self.resolving.keys where !endpoints.contains(key) {
        self.resolving.removeValue(forKey: key)?.stop()
        self.answers[key] = nil
      }
      for endpoint in endpoints where self.resolving[endpoint] == nil {
        guard case .service(let name, let type, let domain, _) = endpoint else { continue }
        let service = NetService(domain: domain, type: type, name: name)
        service.delegate = self
        self.resolving[endpoint] = service
        service.resolve(withTimeout: 5)
      }
      if !results.isEmpty { self.allowed() }
      self.update()
    }
    search.stateUpdateHandler = { [weak self, weak search] state in
      guard let self, let search, self.browser === search else { return }
      switch state {
      // Only the system's refusal counts: nothing found, or a network that
      // isn't up yet, says nothing.
      case .waiting(let e), .failed(let e):
        if case .dns(let code) = e, code == DNSServiceErrorType(kDNSServiceErr_PolicyDenied) {
          self.refused = true
          self.judge()
        }
      case .ready: self.allowed()
      default: break
      }
    }
    search.start(queue: .main)
  }
  private func allowed() {
    refused = false
    if local == .denied { local = .looking }
  }
  func stop(keepRows: Bool = false) {
    probes.cancelAllOperations()
    checking.removeAll()
    probing = nil
    timer?.invalidate()
    timer = nil
    browser?.cancel()
    browser = nil
    resolving.values.forEach { $0.stop() }
    resolving.removeAll()
    answers.removeAll()
    if keepRows { return }
    nearby = []
    reachable = [:]
    probeMS = [:]
  }
  func netServiceDidResolveAddress(_ sender: NetService) {
    guard let key = resolving.first(where: { $0.value === sender })?.key,
      let txt = sender.txtRecordData(),
      let data = NetService.dictionary(fromTXTRecord: txt)["id"],
      let id = String(data: data, encoding: .ascii), id.count == 32, id.allSatisfy(\.isHexDigit),
      (1...65535).contains(sender.port)
    else { return }
    answers[key] = (sender.addresses ?? []).compactMap { data in
      guard data.count == MemoryLayout<sockaddr_in>.size else { return nil }
      let addr = data.withUnsafeBytes { $0.loadUnaligned(as: sockaddr_in.self) }
      guard addr.sin_family == AF_INET, !Self.isHere(addr) else { return nil }
      let ip = IPv4Address(withUnsafeBytes(of: addr.sin_addr) { Data($0) })!
      let octets = ip.rawValue
      guard
        octets[0] == 10 || (octets[0] == 192 && octets[1] == 168)
          || (octets[0] == 172 && (16...31).contains(octets[1]))
      else { return nil }
      return Nearby(id: id, name: sender.name, address: "\(ip):\(sender.port)")
    }
    update()
    check(onlyNew: true)
  }
  /// This Mac's own sharing is on its This Mac page, not in the list. Only an
  /// address of this device can be bound.
  private static func isHere(_ address: sockaddr_in) -> Bool {
    let s = socket(AF_INET, SOCK_DGRAM, 0)
    guard s >= 0 else { return false }
    defer { close(s) }
    var own = address
    own.sin_port = 0
    return withUnsafePointer(to: &own) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.bind(s, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
    } == 0
  }
  private func update() {
    let found = answers.values.flatMap { $0 }.sorted {
      let a = reachable[$0.address] == 1
      let b = reachable[$1.address] == 1
      return a == b ? $0.address < $1.address : a
    }
    if nearby != found { nearby = found }
  }
}

/// A row to pick one of several from. A group with a title is a section of its own,
/// one without follows a line.
private struct ChoicePicker<V: Hashable>: View {
  typealias Group = (title: String?, rows: [(name: String, value: V)])
  let title: String
  @Binding var selection: V
  let groups: [Group]
  #if os(tvOS)
  // Not a Picker: on tvOS 27.0 the page that a form's picker opens is empty, in any app.
  var body: some View {
    NavigationLink { Page(selection: $selection, groups: groups) } label: {
      LabeledContent(title, value: groups.flatMap(\.rows).first { $0.value == selection }?.name ?? "")
    }
  }
  private struct Page: View {
    @Binding var selection: V
    let groups: [Group]
    @FocusState private var focus: V?
    @Environment(\.dismiss) private var dismiss
    var body: some View {
      Form {
        ForEach(groups.indices, id: \.self) { i in
          Section { ForEach(groups[i].rows, id: \.value) { row($0.name, $0.value) } } header: { groups[i].title.map { Text($0) } }
        }
      }.defaultFocus($focus, selection)
    }
    private func row(_ name: String, _ value: V) -> some View {
      Button { selection = value; dismiss() } label: {
        HStack { Text(name); Spacer(); if value == selection { Image(systemName: "checkmark") } }
          // tvOS 27 writes it in white on white.
          .foregroundStyle(focus == value ? Color.black : .primary)
      }.focused($focus, equals: value).accessibilityAddTraits(value == selection ? .isSelected : [])
    }
  }
  #else
  var body: some View {
    Picker(title, selection: $selection) {
      ForEach(groups.indices, id: \.self) { i in
        let rows = ForEach(groups[i].rows, id: \.value) { Text($0.name).tag($0.value) }
        if let title = groups[i].title { Section(title) { rows } } else {
          if i > 0 { Divider() }
          rows
        }
      }
    }
  }
  #endif
}

// The per-computer options, shown under the computer and kept with it.
struct ConnectionOptions: View {
  let computer: Computer
  @Binding var choice: ConnectionChoice
  var resolution = true
  @State private var micTick = false
  @Environment(\.scenePhase) private var phase  // back from Settings, the microphone's line is read anew

  var body: some View {
    Toggle(T("Mute speakers on \(computer.title)"), isOn: $choice.mute)
    #if !os(tvOS)
    .toggleStyle(.switch)
    #endif
    #if !os(tvOS)
    // The microphone, as ClientAudio keeps it for each computer: apps there
    // get it only while one listens. More turns it on or off later.
    Toggle(isOn: Binding(get: { UserDefaults.standard.bool(forKey: "mic.\(computer.id)") },
                         set: { UserDefaults.standard.set($0, forKey: "mic.\(computer.id)"); micTick.toggle() })) {
      Text(T("Use microphone"))
      if let why = ClientAudio.lacking { Text(why) }
    }
    .toggleStyle(.switch).id("\(micTick) \(phase)")
    #endif
    // Only the choices the computer offers; no row when one is left.
    let screens = computer.screenChoices(computer.title)
    if screens.count > 1 {
      ChoicePicker(title: T("Screen"), selection: $choice.shown, groups: [(nil, screens.map { ($0.name, $0.shown) })])
    }
    if let launchers = computer.launchers, !launchers.isEmpty {
      // Desktop, then the launchers, then the programs open there (ids
      // "app:…"), headed only when there are programs: the same groups on
      // every viewer.
      let all = launchers.map { (name: $0[1], value: $0[0]) }
      let apps = all.filter { $0.value.hasPrefix("app:") }, own = all.filter { !$0.value.hasPrefix("app:") }
      let desktop = (name: T("Desktop"), value: "")
      ChoicePicker(title: T("Start in"), selection: $choice.startIn, groups: apps.isEmpty ? [(nil, [desktop] + own)]
        : [(nil, [desktop])] + (own.isEmpty ? [] : [(T("Game launchers"), own)]) + [(T("Apps"), apps)])
    }
    #if os(macOS)
    if resolution {
      Picker(T("Resolution"), selection: $choice.size) {
        Text(Resolution.label(0)).tag(0)
        Divider()
        ForEach(Resolution.sizes, id: \.self) { Text(Resolution.label($0)).tag($0) }
      }
    }
    Picker(selection: $choice.fullScreenStyle) {
      ForEach(FullScreenStyle.allCases, id: \.self) { Text($0.name).tag($0) }
    } label: {
      Text(T("Full screen style"))
      Text(choice.fullScreenStyle.line)
    }
    #endif
    ChoicePicker(title: T("Bandwidth"), selection: $choice.limit,
                 groups: [(nil, [(Bandwidth.label(0), 0)]), (nil, Bandwidth.limits.map { (Bandwidth.label($0), $0) })])
  }
}

struct ComputerEditor: View {
  @Environment(\.dismiss) private var dismiss
  @State var draft: Computer
  #if os(tvOS)
  @State private var showAdvanced = true
  #else
  @State private var showAdvanced = false
  #endif
  let existing: [Computer]
  var forget: (() -> Void)? = nil
  let save: (Computer) -> Void

  private var address: String { draft.address.trimmingCharacters(in: .whitespacesAndNewlines) }
  private var empty: Bool { address.isEmpty }
  private var duplicate: Bool {
    existing.contains {
      $0.id != draft.id
        && ($0.id == Computer.endpoint(address)
          || Computer.endpoint($0.address) == Computer.endpoint(address))
    }
  }
  private var adding: Bool { draft.id.isEmpty }
  private var title: String { adding ? T("Add computer") : T("Edit \(draft.title)") }
  @ViewBuilder private var advanced: some View {
    TextField(T("Connect to"), text: $draft.route, prompt: port(T("Connect to")))
  }
  // The TV shows no title beside a field.
  private func port(_ title: String) -> Text {
    #if os(tvOS)
    Text(verbatim: "\(title), " + T("address:port"))
    #else
    Text(T("address:port"))
    #endif
  }
  #if !os(macOS)
  // tvOS 27 writes the label of a form's selected button in white on white.
  private func row(@ViewBuilder _ button: () -> some View) -> some View {
    #if os(tvOS)
    button().buttonStyle(TVKeyStyle(width: nil, height: 72)).listRowBackground(Color.clear).listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 6, trailing: 16))
    #else
    button()
    #endif
  }
  #endif
  @State private var finding = false
  private var saveButton: some View {
    Button(finding ? T("Checking…") : adding ? T("Continue") : T("Save")) {
      draft.address = address
      guard adding else { return save(draft) }
      finding = true
      Task {
        let found = await Computer.find(address)
        guard finding else { return }  // cancelled
        (draft.address, finding) = (found, false)
        // It may be in the list with the port that was found.
        guard !duplicate else { return }
        draft.id = Computer.endpoint(address)
        save(draft)
      }
    }.disabled(empty || finding || (adding && duplicate)).onDisappear { finding = false }
  }
  @FocusState private var addressFocused: Bool
  // macOS forms put a text field's title beside it; iOS shows only the prompt,
  // so give it the same title-and-value row as Settings.
  @ViewBuilder private func field(_ title: String, _ text: Binding<String>, _ prompt: String) -> some View {
    #if os(iOS)
    LabeledContent(title) {
      TextField(title, text: text, prompt: Text(prompt)).multilineTextAlignment(.trailing)
    }
    #else
    TextField(title, text: text, prompt: Text(prompt))
    #endif
  }
  @ViewBuilder private var fields: some View {
    Section {
      if draft.paired {
        LabeledContent(T("Address")) {
          #if os(tvOS)
          Text(draft.address)
          #else
          Text(draft.address).textSelection(.enabled)
          #endif
        }
      } else {
        field(T("Address"), $draft.address, T("my-pc.local or 192.168.1.20"))
          .focused($addressFocused)
          #if os(iOS)
          .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
          #endif
      }
      field(T("Name"), $draft.nickname, draft.name.isEmpty ? T("Optional") : draft.name)
    } footer: {
      if duplicate && adding {
        Text(T("This computer is already in your list.")).foregroundStyle(Color.lostText)
      } else if adding {
        Text(T("Laminar must be open on that computer."))
      } else if draft.paired {
        Text(T("To change the address, remove this computer and pair again."))
      }
    }
    if draft.paired {
      Section {
        #if os(tvOS)
        advanced
        #else
        DisclosureGroup(T("Advanced"), isExpanded: $showAdvanced) { advanced }
        #endif
      } footer: { if showAdvanced { Text(T("Leave “Connect to” blank to find the computer automatically.")) } }
    }
  }
  var body: some View {
    #if os(macOS)
    VStack(alignment: .leading, spacing: 0) {
      Text(title).font(.headline).padding(.horizontal, 20).padding(.top, 20).padding(.bottom, 4)
      Form { fields }.formStyle(.grouped).scrollDisabled(true).scrollContentBackground(.hidden)
      HStack {
        if let forget {
          Button(T("Remove \(draft.title)…"), role: .destructive, action: forget)
        }
        Spacer()
        Button(T("Cancel")) { dismiss() }.keyboardShortcut(.cancelAction)
        saveButton.keyboardShortcut(.defaultAction)
      }.padding([.horizontal, .bottom], 20)
    }.frame(width: 460).fixedSize(horizontal: false, vertical: true).autocorrectionDisabled()
      .onAppear { addressFocused = adding }
    #else
    NavigationStack {
      Form {
        fields
        #if os(tvOS)
        if draft.paired {
          Section(T("Connection")) {
            ConnectionOptions(computer: draft, choice: $draft.defaults, resolution: false)
            if draft.windows == true && LockedAccess.available(draft, prompt: true) {
              LabeledContent(T("Permission prompts"), value: T("On"))
            }
          }
        }
        #endif
        if let forget {
          Section { row { Button(T("Remove \(draft.title)"), role: .destructive, action: forget) } }
        }
        #if os(tvOS)
        row { saveButton }
        row { Button(T("Cancel")) { dismiss() } }
        #endif
      }
      .textInputAutocapitalization(.never).autocorrectionDisabled()
      .navigationTitle(title)
      #if os(iOS)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) { Button(T("Cancel")) { dismiss() } }
        ToolbarItem(placement: .confirmationAction) { saveButton }
      }
      #else
      .frame(maxWidth: 1120)
      #endif
    }
    #endif
  }
}

private struct Subline: View {
  let text: String, live: Bool
  /// Increased on the selection's blue, where teal can't be read.
  @Environment(\.backgroundProminence) private var on
  var body: some View {
    Text(text).font(.subheadline).foregroundStyle(live && on != .increased ? Color.live : .secondary)
  }
}

struct ComputerList: View {
  @ObservedObject var computers: Computers
  #if os(macOS)
  @ObservedObject var sessions: Sessions
  private var link: Link { selected.map(connection) ?? sessions.idle }
  private func connection(_ computer: Computer) -> Link { sessions.existing(computer.id) ?? sessions.idle }
  private func unavailable(_ computer: Computer) -> Bool {
    let link = connection(computer)
    if link.active || link.waking != nil { return false }
    return link.desired || link.status == T("Removing…") || sessions.pairing?.id == computer.id
      || !computer.paired && (sessions.pairing != nil || Link.pairingBusy)
  }
  #else
  @ObservedObject var link: Link
  #endif
  @Binding var size: Int
  @Binding var scale: Int
  let connect: (Computer, String, ConnectionChoice) -> Void
  // Carry the intent with the presented item. A separate @State flag can
  // still have its previous value in the sheet's captured view.
  private struct Editor: Identifiable {
    let computer: Computer
    let pair: Bool
    var id: String { (pair ? "pair" : "edit") + computer.id }
  }
  @State private var editor: Editor?
  @State var removal: Computer?
  @State private var selection: String?
  @State private var detailWidth: CGFloat = 0
  #if !os(tvOS)
  @State private var history = NavigationPath()
  @Environment(\.scenePhase) private var phase
  #endif
  @State private var installHelp = false
  @State private var inviting = false
  @State private var scanning = false
  @State private var settings = false
  #if os(macOS)
  @Environment(\.openWindow) private var open
  @ObservedObject var share = ShareModel.shared
  /// The row selected when the window opens (snapshots); else the first paired computer.
  var initial: String? = nil
  static let thisMac = "this-mac"
  static let settingsPage = "settings"
  @Environment(\.controlActiveState) private var active
  /// The list's own selection is blue only while it has the keyboard: these rows follow it.
  @FocusState private var sidebarFocused: Bool
  @Environment(\.colorScheme) private var scheme
  /// A selected row's background, as the list draws its own: blue in the
  /// window in front, grey behind another.
  private var picked: AnyShapeStyle {
    active == .key && sidebarFocused ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(Color.primary.opacity(scheme == .dark ? 0.066 : 0.045))
  }
  /// Laminar › Settings… (⌘,) opens the Settings page.
  static let openSettings = Notification.Name("open settings")
  /// File › Add computer… (⌘N) does what "By address…" does in the list.
  static let addComputer = Notification.Name("add computer")
  #endif
  private func busy(_ link: Link) -> Bool { link.status == T("Connecting…") || link.status == T("Removing…") }
  private var busy: Bool { busy(link) }
  private var signInCheck: String {
    #if os(macOS)
    (link.selected?.id ?? "") + "\0" + link.status
    #else
    link.status
    #endif
  }
  private var selected: Computer? {
    let rows = computers.rows
    return rows.first { $0.id == selection } ?? recent ?? rows.first
  }
  /// The computer connected to last: what the list shows after a session
  /// and after a restart.
  private var recent: Computer? {
    computers.rows.filter { $0.paired && $0.lastConnected != nil }.max { $0.lastConnected! < $1.lastConnected! }
  }
  #if !os(macOS)
  private func openPairRequest() {
    guard let computer = link.pairRequest else { return }
    link.pairRequest = nil
    // The Lost sheet is still going away: a sheet shown now is dropped.
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { editor = Editor(computer: computer, pair: true) }
  }
  #endif
  // Connect is instant: a paired computer connects with its own saved options.
  private func choose(_ computer: Computer) {
    #if os(macOS)
    guard !unavailable(computer) else { return }
    if connection(computer).active { open(id: "stream", value: computer.id); return }
    let link = computer.paired ? sessions.link(computer.id) : connection(computer)
    #endif
    if link.waking != nil { link.stopWaking(); return }
    link.status = ""
    link.busyElsewhere = false
    link.mustPair = false
    link.forgotten = false
    if computer.paired { connect(computer, "", computer.defaults) }
    else {
      #if os(macOS)
      sessions.pair(computer, saved: computers.saved.contains { $0.id == computer.id })
      #else
      editor = Editor(computer: computer, pair: true)
      #endif
    }
  }
  private func add() { editor = Editor(computer: Computer(id: "", address: ""), pair: false) }
  private func state(_ computer: Computer) -> LinkState {
    #if os(macOS)
    let link = connection(computer)
    #endif
    if link.selected?.id == computer.id && (link.active || busy(link) || link.waking != nil) { return link.linkState }
    return computers.availability(computer)
  }
  private func subline(_ computer: Computer, _ state: LinkState) -> String {
    if !computer.paired { return T("Not paired") }
    if state == .unreachable, let date = computer.lastConnected {
      return T("Unreachable · seen \(date.formatted(.relative(presentation: .numeric, unitsStyle: .narrow)))")
    }
    if state == .unknown, let date = computer.lastConnected {
      return T("Seen \(date.formatted(.relative(presentation: .numeric, unitsStyle: .narrow)))")
    }
    #if os(macOS)
    let link = connection(computer)
    #endif
    let ms = state == .ready ? computers.probeMS[computer.destination]
      : state == .streaming && link.stats.rtt > 0 ? Int(link.stats.rtt.rounded()) : nil
    return state.name + (ms.map { " · " + T("\($0) ms") } ?? "")
  }
  @ViewBuilder private func actions(_ computer: Computer) -> some View {
    if let saved = computers.saved.first(where: { $0.id == computer.id }) {
      #if os(macOS)
      let link = connection(computer)
      Button(link.active ? T("Show session") : link.waking != nil ? T("Stop") : computer.paired ? T("Connect") : T("Pair…")) {
        choose(computer)
      }.disabled(unavailable(computer))
      Group {
        Button(T("Edit…")) { editor = Editor(computer: saved, pair: false) }
        Divider()
        Button(T("Remove…"), role: .destructive) { removal = saved }
      }.disabled(link.desired || link.active || unavailable(computer))
      #else
      Button(T("Connect")) { choose(saved) }.disabled(busy || link.active)
      Button(T("Edit…")) { editor = Editor(computer: saved, pair: false) }
      Divider()
      Button(T("Remove…"), role: .destructive) { removal = saved }
      #endif
    } else {
      Button(T("Pair…")) { choose(computer) }
        #if os(macOS)
        .disabled(unavailable(computer))
        #endif
    }
  }
  @ViewBuilder private func row(_ computer: Computer) -> some View {
    let st = state(computer)
    let label = HStack(spacing: 10) {
      DeviceIcon(computer: computer, state: st, size: rowMark)
      VStack(alignment: .leading, spacing: 1) {
        Text(computer.title).foregroundStyle(.primary)
        Subline(text: subline(computer, st), live: st == .streaming)
      }.lineLimit(1)
      Spacer(minLength: 0)
      #if !os(tvOS)
      if !computer.paired {
        Button(T("Pair")) { choose(computer) }.buttonStyle(.bordered).controlSize(.small)
          #if os(macOS)
          .disabled(unavailable(computer))
          #endif
      }
      #endif
    }.contentShape(Rectangle())
    #if os(macOS)
    label.padding(.vertical, 3).tag(computer.id).selectionDisabled(!computer.paired)
    #elseif os(iOS)
    Group {
      if computer.paired { NavigationLink(value: computer.id) { label } }
      else { label.onTapGesture { choose(computer) } }
    }.swipeActions(allowsFullSwipe: false) { actions(computer) }.contextMenu { actions(computer) }
    #else
    Button { choose(computer) } label: { label }.contextMenu { actions(computer) }
    #endif
  }
  /// Above a computer's icon on its page. On the Mac the title bar is room
  /// enough: at the window's first size the last row is no longer cut off.
  private var headerTop: CGFloat {
    #if os(macOS)
    0
    #else
    24
    #endif
  }
  private var rowMark: CGFloat {
    #if os(macOS)
    22
    #else
    28
    #endif
  }
  var body: some View {
    content
      .sheet(item: $editor) { item in
        #if !os(tvOS)
        if item.pair {
          #if os(macOS)
          let link = sessions.link(item.computer.id)
          #endif
          PairSheet(computer: item.computer, link: link, address: add) { connect(item.computer, $0, item.computer.defaults) }
            .interactiveDismissDisabled(busy(link) || link.active).presentationDetents([.medium])
            #if os(macOS)
            .onReceive(link.$finishingPair) { finishing in
              if link.active && !finishing { selection = item.computer.id; editor = nil }
            }
            .onDisappear { sessions.closedPair(link) }
            #endif
        } else { edit(item) }
        #else
        edit(item)
        #endif
      }
      #if !os(tvOS)
      .sheet(isPresented: $inviting) { InvitePage(computers: computers) }
      #endif
      #if os(iOS)
      .sheet(isPresented: $scanning) { ScanPage(letting: Letting(computers.rows)) }
      #endif
      #if !os(macOS)
      .onChange(of: editor?.id) {
        if !busy { link.code = ""; link.status = "" }
      }
      #endif
      .confirmationDialog(T("Remove \(removal?.title ?? "")?"),
        isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
        titleVisibility: .visible, presenting: removal
      ) { computer in
        Button(T("Remove"), role: .destructive) {
          #if os(macOS)
          let link = sessions.link(computer.id)
          guard !link.active, !link.desired else { return }
          link.forget(computer.id) { sessions.forget(computer.id); computers.forget(computer) }
          #else
          link.forget(computer.id) { computers.forget(computer) }
          #endif
        }
      } message: { computer in
        Text(T("You’ll have to pair again to connect."))
      }
      #if os(macOS)
      .task(id: sessions.pairing?.id) {
        guard let computer = sessions.pairing else { return }
        // Another sheet (including a child page's) may still be going away.
        while editor != nil || inviting || removal != nil ||
          NSApp.windows.contains(where: { $0.identifier?.rawValue.hasPrefix("viewer") == true && $0.attachedSheet != nil }) {
          try? await Task.sleep(for: .milliseconds(100))
          if Task.isCancelled { return }
        }
        editor = Editor(computer: computer, pair: true)
      }
      #else
      .onChange(of: link.pairRequest?.id) { openPairRequest() }
      // On the iPhone the list comes back only after Pair again leaves the
      // stream page, so a request made there is still waiting.
      .onAppear { openPairRequest() }
      #endif
      .onDisappear { computers.stop() }
      #if !os(tvOS) && !UI_TEST
      // Nothing answered: perhaps the PC is on and nobody has signed in yet.
      .task(id: signInCheck) {
        if link.person && !link.status.isEmpty && !busy && !link.active { await link.lookForSignIn() }
      }
      #endif
      #if os(macOS)
      .overlay { if !link.active { LockedOverlay(link: link, locked: link.lockedScreens) } }
      #else
      .task(id: link.active) {
        #if !UI_TEST
        #if os(iOS) && targetEnvironment(simulator)
        #if FIXTURE
        if let preview = argument("--computers-preview") { return show(preview) }
        #endif
        if CommandLine.arguments.contains("-pairSheet") {
          choose(Computer(id: "preview", address: "", name: "Office Mac"))
          return
        }
        #endif
        if link.active {
          computers.stop(keepRows: true)
          if editor?.pair == true {
            selection = link.selected?.id
            do { try await Task.sleep(for: .milliseconds(600)) } catch { return }
            editor = nil
          }
          link.finishingPair = false
        } else if !link.desired && argument("--connect") == nil {
          #if !FIXTURE
          computers.start()
          #endif
        }
        #endif
      }
      #endif
  }
  #if FIXTURE && os(iOS) && targetEnvironment(simulator)
  /// --computers-preview NAME, for pictures of every screen.
  private func show(_ name: String) {
    guard let first = computers.saved.first, name != "list" else {
      if name == "empty-add" { add() }
      return
    }
    if name.hasPrefix("mac-login") || ["page", "editor", "forgotten", "busy", "sessions", "failed", "waking", "elsewhere"].contains(name) { selection = first.id }
    let pc = computers.saved.first { $0.windows == true }
    switch name {
    case _ where name.hasPrefix("locked-"): selection = pc?.id  // A PC’s page.
    case "editor": editor = Editor(computer: first, pair: false)
    case "add": add()
    case _ where name.hasPrefix("pair"): editor = Editor(computer: computers.rows.last!, pair: true)
    case "invite", "invited": inviting = true
    case _ where name.hasPrefix("scan"): scanning = true
    case "settings": settings = true
    case "forget": removal = first
    case "busy": (link.selected, link.status) = (first, T("Connecting…"))
    case "failed": (link.selected, link.status) = (first, Link.unreached)
    case "waking": (link.selected, link.status) = (first, T("Waking \("Workshop")… This may take a minute."))
    case "elsewhere": (link.selected, link.busyElsewhere) = (first, true)
    case "forgotten": (link.forgotten, link.selected) = (true, first)
    case "sessions", "session", "sessions-none":  // none: with a computer never used
      let first = name == "sessions-none" ? pc ?? first : first
      selection = first.id
      Task {
        try? await Task.sleep(for: .seconds(1))
        history.append(HistoryOf(id: first.id))
        guard name == "session", let long = await first.history.sessions().max(by: { $0.length < $1.length }) else { return }
        history.append(long)
      }
    default: break
    }
  }
  #endif
  private func edit(_ item: Editor) -> some View {
    ComputerEditor(draft: item.computer, existing: computers.saved,
      forget: item.computer.id.isEmpty ? nil : { editor = nil; removal = item.computer }
    ) { result in
      var result = result
      // The sheet may be older than what a session kept about its window.
      if let now = computers.saved.first(where: { $0.id == result.id }) {
        (result.fullScreen, result.frame, result.windowPlaces) = (now.fullScreen, now.frame, now.windowPlaces)
      }
      #if os(macOS)
      if !item.computer.id.isEmpty { sessions.edited(item.computer, to: result) }
      #endif
      computers.save(result)
      selection = result.id
      #if os(macOS)
      editor = nil
      if item.computer.id.isEmpty { sessions.pair(result) }
      #else
      editor = item.computer.id.isEmpty ? Editor(computer: result, pair: true) : nil
      #endif
    }
  }
  @ViewBuilder private var messages: some View {
    if link.away && !link.active && !busy && editor == nil {
      if link.retryAsking || link.selected?.greeterOnly == true {
        Text(link.lostTitle)
        if !link.lostNote.isEmpty { Text(link.lostNote) }
      } else {
        Text(T("\(link.hostName) is locked. No one is signed in."))
      }
      Button(link.lostAction) { link.lostChosen() }
    } else if !link.status.isEmpty && !busy && editor == nil && !link.lost {
      #if os(tvOS)
      Text(link.status)
      #else
      Text(link.loginWarning.isEmpty ? link.status : link.loginWarning)
      #endif
    }
    // Busy with no session showing: the offer lives here, not in a sheet.
    if link.busyElsewhere && !link.active && !busy && editor == nil {
      Text(link.busyText)
      Button(link.lostAction) { link.lostChosen() }
    }
    // Forgotten with no session showing: offer pairing here; never start it.
    if link.forgotten && !link.active && !busy && editor == nil {
      Text(link.forgottenText)
      Button(link.lostAction) { link.lostChosen() }
    }
  }
  #if os(macOS)
  /// Without a computer: the two things Laminar does. Once this Mac is shared, only adding is left.
  private var begin: some View {
    VStack(spacing: 20) {
      FlowMark(state: .ready, height: 44)
      Text(T("What would you like to do?")).font(.title2.bold())
      HStack(spacing: 12) {
        choice(T("Use another computer"), T("See and use it from here. Laminar must be open on that computer."), "display", add)
        choice(T("Share this Mac"), T("See and use it from your other devices."), "rectangle.inset.filled.and.person.filled") { selection = Self.thisMac }
      }.fixedSize(horizontal: false, vertical: true)
      Text(T("Computers running Laminar on this network appear on the left.")).font(.callout).foregroundStyle(.secondary)
      Button(T("Pair with your phone…")) { inviting = true }.buttonStyle(.link)
      messages.font(.callout).foregroundStyle(.secondary)
    }.frame(maxWidth: 480).padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
  }
  private func choice(_ title: String, _ note: String, _ symbol: String, _ act: @escaping () -> Void) -> some View {
    Button(action: act) {
      VStack(alignment: .leading, spacing: 4) {
        Image(systemName: symbol).font(.title2).frame(height: 28).padding(.bottom, 6)
        Text(title).font(.headline)
        Text(note).font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.leading)
      }.padding(16).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12)).contentShape(Rectangle())
    }.buttonStyle(.plain)
  }
  #endif
  #if !os(tvOS)
  @ViewBuilder private var emptyActions: some View {
    if computers.local == .notAsked {
      Button(T("Scan for computers")) { computers.scan() }.buttonStyle(.borderedProminent).controlSize(.large)
      Button(T("Add computer…"), action: add).controlSize(.large)
    } else {
      Button(T("Add computer…"), action: add).buttonStyle(.borderedProminent).controlSize(.large)
    }
    Button(T("Pair with your phone…")) { inviting = true }.controlSize(.large)
    Button(T("How do I set up a computer?")) { installHelp = true }.buttonStyle(.borderless)
      .popover(isPresented: $installHelp) {
        Text(T("Install Laminar on the computer you want to use, open it, and turn on sharing. Then choose the computer here and type the code from this device in Laminar on that computer."))
          .frame(width: 260).padding()
      }
  }
  private var empty: some View {
    ContentUnavailableView {
      Label { Text(T("No computers yet")) } icon: { FlowMark(state: .ready, height: 44) }
    } description: {
      Text(T("Open Laminar on a computer on this network, or add one by its address."))
    } actions: {
      #if os(macOS)
      // Below each other where a language's words are too long for one row.
      // One view with the message: macOS puts several actions beside each other, out of the window.
      VStack {
        search.fixedSize(horizontal: false, vertical: true)
        ViewThatFits(in: .horizontal) { HStack { emptyActions }; VStack { emptyActions }.fixedSize() }
        messages.font(.callout).foregroundStyle(.secondary)
      }
      #else
      search
      emptyActions
      messages.font(.callout).foregroundStyle(.secondary)
      #endif
    }
  }
  @ViewBuilder private var search: some View {
    if computers.local != .notAsked { LocalSearch(computers: computers, centred: true).font(.callout).multilineTextAlignment(.center) }
  }
  #endif
  @ViewBuilder private var content: some View {
    #if os(macOS)
    NavigationSplitView {
      List(selection: $selection) {
        groups
        // Right under the last computer, on every viewer.
        Section {
          Menu {
            Button(T("By address…"), action: add).keyboardShortcut("n")
            Button(T("With your phone…")) { inviting = true }
          } label: { SidebarLabel(title: T("Add computer")) { Image(systemName: "plus").foregroundStyle(.tint) } }.menuStyle(.button).buttonStyle(.plain)
            .menuIndicator(.hidden)
        }
      }
        // Double-click (or Return) on a computer connects, like opening a document.
        .contextMenu(forSelectionType: String.self) { ids in
          if let computer = computers.rows.first(where: { ids.contains($0.id) }) { actions(computer) }
        } primaryAction: { ids in
          guard let computer = computers.rows.first(where: { ids.contains($0.id) }) else { return }
          choose(computer)
        }
        .focused($sidebarFocused)
        // The keyboard starts in the list, never in a field of the page beside it.
        .defaultFocus($sidebarFocused, true)
        .frame(minWidth: 220)
        .navigationSplitViewColumnWidth(min: 220, ideal: 240, max: 320)
        .toolbar(removing: .sidebarToggle)
        // A longer list ends above it, not under its text.
        .scrollEdgeEffectStyle(.hard, for: .bottom)
        .safeAreaBar(edge: .bottom) {
          VStack(alignment: .leading, spacing: 0) {
            // In the computers' columns: icon, then text.
            if computers.local == .notAsked {
              Button { computers.scan() } label: {
                SidebarLabel(title: T("Scan for computers")) { Image(systemName: "dot.radiowaves.left.and.right") }
                  .foregroundStyle(.tint).contentShape(Rectangle())
              }.buttonStyle(.plain).padding(.horizontal, Sidebar.inset).padding(.vertical, 8)
            } else {
              LocalSearch(computers: computers).font(.callout).buttonStyle(.link)
                .padding(.horizontal, Sidebar.inset).padding(.vertical, 10)
            }
            // Sharing this Mac: set once, so at the bottom, under a line.
            Divider().padding(.horizontal, Sidebar.outer + 4)
            // Selected, it looks like a selected computer above it.
            Button { selection = Self.thisMac; sidebarFocused = true } label: {
              ThisMacRow(share: share).padding(.horizontal, Sidebar.inset - Sidebar.outer).frame(maxWidth: .infinity, alignment: .leading)
                .frame(minHeight: Sidebar.rowHeight)
                .background(selection == Self.thisMac ? picked : AnyShapeStyle(.clear),
                            in: RoundedRectangle(cornerRadius: Sidebar.radius))
                .environment(\.backgroundProminence, selection == Self.thisMac && active == .key && sidebarFocused ? .increased : .standard)
                .foregroundStyle(selection == Self.thisMac && active == .key && sidebarFocused ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
                .contentShape(Rectangle())
            }.buttonStyle(.plain).padding(.horizontal, Sidebar.outer).padding(.top, 6)
            // Settings for the whole app, below This Mac, as on Windows.
            Button { selection = Self.settingsPage; sidebarFocused = true } label: {
              SidebarLabel(title: T("Settings")) { Image(systemName: "gearshape").foregroundStyle(selection == Self.settingsPage && active == .key && sidebarFocused ? AnyShapeStyle(.white) : AnyShapeStyle(.secondary)) }
                .padding(.horizontal, Sidebar.inset - Sidebar.outer).frame(maxWidth: .infinity, alignment: .leading)
                .frame(minHeight: 34)
                .background(selection == Self.settingsPage ? picked : AnyShapeStyle(.clear),
                            in: RoundedRectangle(cornerRadius: Sidebar.radius))
                .environment(\.backgroundProminence, selection == Self.settingsPage && active == .key && sidebarFocused ? .increased : .standard)
                .foregroundStyle(selection == Self.settingsPage && active == .key && sidebarFocused ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
                .contentShape(Rectangle())
            }.buttonStyle(.plain).padding(.horizontal, Sidebar.outer).padding(.top, 2).padding(.bottom, Sidebar.outer)
          }
        }
    } detail: {
      Group {
        if selection == Self.thisMac { SharePage(share: share) }
        else if selection == Self.settingsPage { SettingsView(link: sessions.idle) }
        else if let selected { detailStack(selected) }
        else if computers.rows.isEmpty && !share.on {
          // Outside a scroll view, this page left the sidebar beside it empty:
          // no Scan for computers, no Add computer, no This Mac (macOS 27.3).
          ScrollView { begin.containerRelativeFrame(.vertical) }.scrollBounceBehavior(.basedOnSize)
        } else { empty }
      // A hard edge once scrolled: under a soft one, text that scrolled up
      // still showed through the round back button.
      // At rest there is still no band over the page.
      }.scrollEdgeEffectStyle(.hard, for: .top)
        .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
        .background(NoTitlebarLine())
    }
    .toolbar(removing: .title)
    // On every page, so the title bar keeps one height and the traffic lights
    // and the sidebar stay put; and Settings always one click away (⌘, too).
    .toolbar {
      // Nothing to see: an item on every page keeps the title bar one height,
      // so the traffic lights and the sidebar stay put from page to page.
      // In the middle: before the Back button it pushed that 36 points to the right.
      ToolbarItem(placement: .principal) { Color.clear.frame(width: 1, height: 1).accessibilityHidden(true) }
        .sharedBackgroundVisibility(.hidden)
    }
    .onReceive(NotificationCenter.default.publisher(for: Self.openSettings)) { _ in selection = Self.settingsPage }
    // Not over a sheet that is open: it would take its place, with what was typed there.
    .onReceive(NotificationCenter.default.publisher(for: Self.addComputer)) { _ in
      if editor == nil && !inviting && removal == nil { add() }
    }
    // No toolbar band over the page: its background runs to the window's top
    // as the sidebar's does; the pages' soft scroll edge keeps text that
    // scrolls under the buttons readable.
    .toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
    .onAppear { share.watch() }
    .onAppear { if selection == nil { selection = initial ?? recent?.id ?? computers.rows.first(where: \.paired)?.id } }
    .frame(minWidth: 680, minHeight: 460)
    .onAppear {
      #if !UI_TEST
      sessions.open = open
      if let address = argument("--connect") {
        let endpoint = Computer.endpoint(address)
        let saved = computers.saved.first { $0.id == endpoint } ?? computers.saved.first {
          $0.destination == endpoint || $0.candidates.map(Computer.endpoint).contains(endpoint)
        }
        let link = sessions.link(saved?.id ?? endpoint)
        guard link.connects == 0 else { return }
        link.selected = saved
        link.saveComputer = { computers.save($0) }
        selection = saved?.id
        link.native = !CommandLine.arguments.contains("--desktop")
        link.resize(Link.streamSize(saved), Link.streamScreen(saved)?.backingScaleFactor ?? 2)
        // A launch with --connect is a person asking, as on iOS.
        link.connectAsPerson()
      }
      #endif
    }
    #if !UI_TEST && !FIXTURE
    // Beside a stream nothing searches or asks the network, unless this window is in use.
    .onChange(of: active == .key || sessions.front == nil, initial: true) { _, look in
      if !look { computers.stop(keepRows: true) } else if argument("--connect") == nil || sessions.front != nil { computers.start() }
    }
    #endif
    #elseif os(iOS)
    if computers.rows.isEmpty {
      NavigationStack {
        ScrollView { empty.containerRelativeFrame(.vertical) }.refreshable { await rescan() }
          .navigationTitle(T("Computers")).navigationBarTitleDisplayMode(.large)
      }
    } else {
      NavigationSplitView {
        List(selection: $selection) {
          groups
          // Right under the computers it finds.
          if computers.local == .notAsked || !computers.notice.isEmpty {
            Section { LocalSearch(computers: computers) }
          }
          Section {
            Button(action: add) { Label(T("Add computer"), systemImage: "plus") }.disabled(busy || link.active)
            Button { inviting = true } label: { Label(T("Pair with your phone"), systemImage: "qrcode") }.disabled(busy || link.active)
          }
          if computers.rows.contains(where: \.paired) {
            Section {
              Button { scanning = true } label: { Label(T("Scan a new device’s code"), systemImage: "qrcode.viewfinder") }.disabled(busy || link.active)
            }
          }
          if selection == nil { messages }
        }.listStyle(.insetGrouped)
          .navigationTitle(T("Computers")).navigationBarTitleDisplayMode(.large)
          .toolbar {
            Button(T("Settings"), systemImage: "gearshape") { settings = true }
          }
          .refreshable { await rescan() }
      } detail: {
        if let selected { detailStack(selected) }
      }.sheet(isPresented: $settings) { SettingsView(link: link) }
    }
    #else
    Form {
      Text(T("Computers")).font(.largeTitle.bold())
      messages
      groups
      Button(action: add) { Label(T("Add computer"), systemImage: "plus") }.disabled(busy || link.active)
      Section(T("Display")) {
        Picker(T("Size"), selection: $size) {
          Text(T("This screen")).tag(0)
          Text("960 × 600").tag(960)
          Text("1280 × 800").tag(1280)
          Text("1920 × 1080").tag(1920)
        }
        if size != 0 {
          Picker(T("Scale"), selection: $scale) {
            Text("1×").tag(1)
            Text("2×").tag(2)
          }
        }
        Picker(T("Frame rate"), selection: $link.gameHz) {
          Text(T("Automatic")).tag(0)
          Text(T("\(60) fps")).tag(60)
          Text(T("\(120) fps")).tag(120)
        }
        LogsToggle()
      }.disabled(busy)
    }.frame(maxWidth: 1120).frame(maxWidth: .infinity)
    #if FIXTURE && os(tvOS)
    .task {
      guard CommandLine.arguments.contains("--pair-screen"), link.address == "127.0.0.1:49785",
            !link.code.isEmpty else { return }
      let trial = Computer(id: link.address, address: link.address, name: "Laminar Trial")
      computers.save(trial)
      do { try await Task.sleep(for: .seconds(3)) } catch { return }
      choose(trial)
    }
    #endif
    #endif
  }
  #if os(iOS)
  @MainActor private func rescan() async {
    #if !FIXTURE && !UI_TEST
    computers.stop(keepRows: true)
    computers.start()
    try? await Task.sleep(for: .milliseconds(600))
    #endif
  }
  #endif
  private var groups: some View {
    ForEach([true, false], id: \.self) { paired in
      let rows = computers.rows.filter { $0.paired == paired }
      if !rows.isEmpty || (!paired && computers.scanning) {
        Section {
          ForEach(rows) { computer in row(computer) }
        } header: {
          HStack(spacing: 6) {
            Text(paired ? T("Paired") : T("On this network"))
            if !paired && computers.scanning { ProgressView().controlSize(.mini) }
          }
        }
        #if !os(macOS)
        .disabled(busy || link.active)
        #endif
      }
    }
  }
  #if !os(tvOS)
  private func options(_ computer: Computer) -> Binding<ConnectionChoice> {
    Binding(get: { computers.saved.first { $0.id == computer.id }?.defaults ?? computer.defaults }) { choice in
      guard var saved = computers.saved.first(where: { $0.id == computer.id }) else { return }
      saved.defaults = choice
      computers.save(saved)
    }
  }
  private var hint: String { T("Press ⌘ twice for the menu") }
  /// The computer's page, with its sessions one level down.
  private func detailStack(_ computer: Computer) -> some View {
    NavigationStack(path: $history) {
      detail(computer).historyPages(computer)
    }.onChange(of: selection) { history = NavigationPath() }
      #if UI_TEST
      .onReceive(NotificationCenter.default.publisher(for: .init("open sessions"))) {
        if let s = $0.object as? PastSession { history.append(s) } else { history.append(HistoryOf(id: computer.id)) }
      }
      #endif
  }
  private func detail(_ computer: Computer) -> some View {
    let status = state(computer)
    let current = link.active && link.selected?.id == computer.id
    return Form {
      Section {
        if computer.paired {
          ConnectionOptions(computer: computer, choice: options(computer))
            .disabled(busy || link.active)
          LockedRow(computer: computer)
          HistoryRowLink(computer: computer, live: current)
            #if os(macOS)
            .id(computer.id)
            #endif
        }
      } header: {
        VStack(spacing: 6) {
          // The computer's own icon: the mark shows once, not on every page.
          DeviceIcon(computer: computer, state: status, size: 52).padding(.bottom, 6)
          Text(computer.title).font(.title.weight(.semibold)).foregroundStyle(.primary)
          Text(subline(computer, status)).font(.body).foregroundStyle(status.tint)
          Button {
            choose(computer)
          } label: {
            Text(current ? T("Show session") : link.waking != nil ? T("Stop") : busy ? T("Connecting…") : computer.paired ? T("Connect") : T("Pair…"))
              .frame(minWidth: 120)
          }.buttonStyle(.borderedProminent).controlSize(.large).keyboardShortcut(.defaultAction)
            #if os(macOS)
            .disabled(unavailable(computer))
            #else
            .disabled(busy || (link.active && !current))
            #endif
            .padding(.top, 12)
          messages.font(.callout).foregroundStyle(.secondary).padding(.top, 4)
          #if os(iOS)
          if computer.paired && GCKeyboard.coalesced != nil { Text(hint).font(.footnote).foregroundStyle(.secondary) }
          #endif
        }.multilineTextAlignment(.center).frame(maxWidth: .infinity).padding(.top, headerTop).padding(.bottom, 16)
          .textCase(nil)
      }
      if computer.paired {
        Section {
          Button(T("Remove…"), role: .destructive) { removal = computer }
            .foregroundStyle(Color.lostText)
            #if os(macOS)
            .buttonStyle(.borderless)
            .disabled(link.desired || link.active || unavailable(computer))
            #else
            .disabled(busy || link.active)
            #endif
        }
      }
    }
    .formStyle(.grouped)
    #if !UI_TEST
    // When its page opens, when it begins to answer, after a session, and when
    // someone comes back to this window or app.
    .task(id: "\(computer.id) \(status) \(link.active) \(phase)") {
      guard phase == .active, status == .ready, !link.active, let offer = await computer.offer(),
        var saved = computers.saved.first(where: { $0.id == computer.id }),
        saved.launchers != saved.startable(offer.launchers) || saved.monitors ?? [] != offer.monitors
      else { return }
      saved.launchers = saved.startable(offer.launchers)
      saved.monitors = offer.monitors
      computers.save(saved)
    }
    #endif
    #if os(macOS)
    // The form spans the whole column so its scroll edge lines up with the
    // toolbar; margins keep the content itself at a readable width.
    .contentMargins(.horizontal, max(20, (detailWidth - 560) / 2), for: .scrollContent)
    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { detailWidth = $0 }
    .scrollEdgeEffectStyle(.soft, for: .top)
    .toolbar {
      ToolbarSpacer(.flexible)
      if computer.paired {
        ToolbarItem(placement: .primaryAction) {
          Button(T("Edit…"), systemImage: "pencil") { editor = Editor(computer: computer, pair: false) }
            .disabled(link.desired || link.active || unavailable(computer))
            .help(T("Edit \(computer.title)"))
        }
      }
    }
    #else
    // The header already names the computer, so the bar only carries actions.
    .navigationTitle(computer.title).navigationBarTitleDisplayMode(.inline)
    .toolbar(removing: .title)
    .toolbar {
      if computer.paired {
        Button(T("Edit…"), systemImage: "pencil") { editor = Editor(computer: computer, pair: false) }
      }
    }
    #endif
  }
  #endif
}

// A computer's icon: what kind of machine it is, with its state as a dot.
struct DeviceIcon: View {
  let computer: Computer
  let state: LinkState
  var size: CGFloat = 22
  private var symbol: String { computer.windows == true ? "pc" : "desktopcomputer" }
  private var dot: Color? {
    switch state {
    case .ready: .green
    case .streaming, .connecting: .live
    case .adapting, .reconnecting: .orange
    case .lost: .red
    case .asleep, .unreachable, .unknown: nil
    }
  }
  var body: some View {
    Image(systemName: symbol).font(.system(size: size * 0.78)).foregroundStyle(.secondary)
      .frame(width: size + 4, height: size)
      .opacity(state == .unreachable || state == .asleep ? 0.45 : 1)
      .overlay(alignment: .bottomTrailing) {
        if let dot, computer.paired {
          Circle().fill(dot).frame(width: size * 0.36, height: size * 0.36)
            .overlay(Circle().strokeBorder(.background, lineWidth: 1.5)).offset(x: 2, y: 2)
        }
      }
      .accessibilityLabel(state.name)
  }
}

/// The one "Keep session logs" switch, on every Apple viewer (TV too).
struct LogsToggle: View {
  @AppStorage("logs") private var logs = true
  var body: some View {
    Toggle(T("Keep session logs"), isOn: $logs)
      .onChange(of: logs, initial: true) { _, on in _ = live_logs(on ? 1 : 0) }
  }
}

#if os(macOS)
/// The window's titlebar draws a line across the right panel under its
/// buttons, on every page; the panels run to the top without it.
private struct NoTitlebarLine: NSViewRepresentable {
  final class Probe: NSView {
    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      clear()
      DispatchQueue.main.async { self.clear() }
    }
    /// The window's own line and each split column's (the right panel's).
    func clear() {
      guard let window else { return }
      window.titlebarSeparatorStyle = .none
      window.titlebarAppearsTransparent = true
      func walk(_ c: NSViewController?) {
        guard let c else { return }
        (c as? NSSplitViewController)?.splitViewItems.forEach { $0.titlebarSeparatorStyle = .none }
        c.children.forEach(walk)
      }
      walk(window.contentViewController)
    }
  }
  func makeNSView(context: Context) -> NSView { Probe() }
  func updateNSView(_ view: NSView, context: Context) { (view as? Probe)?.clear() }
}
#endif

#if os(macOS)
/// The Mac sidebar's measures, so rows outside the list line up with its rows.
enum Sidebar {
  /// From the sidebar's edge to a selected row's background.
  static let outer: CGFloat = 10
  /// From the sidebar's edge to the icon column.
  static let inset: CGFloat = 16
  static let radius: CGFloat = 8
  static let rowHeight: CGFloat = 44
}

/// A sidebar row outside the list: the icon in the computers' icon column,
/// the words in their text column.
struct SidebarLabel<Icon: View>: View {
  let title: String
  @ViewBuilder let icon: Icon
  var body: some View {
    HStack(spacing: 10) {
      icon.font(.system(size: 15, weight: .medium)).frame(width: 26, height: 22)
      Text(title).lineLimit(1)
    }
  }
}
#endif

/// Looking for computers on this network, said once in the list on every
/// Apple viewer: Scan before the system was asked,
/// and the way to Settings only when it was refused.
struct LocalSearch: View {
  @ObservedObject var computers: Computers
  var centred = false
  var body: some View {
    if computers.local == .notAsked {
      Button { computers.scan() } label: { Label(T("Scan for computers"), systemImage: "dot.radiowaves.left.and.right") }
    } else if !computers.notice.isEmpty {
      VStack(alignment: centred ? .center : .leading, spacing: 6) {
        Text(computers.notice).foregroundStyle(.secondary)
        if computers.local == .denied {
          Button(settingsTitle) { open() }
        }
      }
    }
  }
  #if os(macOS)
  private let settingsTitle = T("Open System Settings")
  private func open() {
    if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork") { NSWorkspace.shared.open(url) }
  }
  #else
  private let settingsTitle = T("Open Settings")
  private func open() {
    if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
  }
  #endif
}
