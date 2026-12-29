import CryptoKit
import ImageIO
#if !os(tvOS)
import LocalAuthentication
#endif
import Network
import SwiftUI

// A Mac's login window or a Windows PC's locked screens, over a
// connection of their own (core/live/src/locked.rs).
// The Mac and the phones; an Apple TV has no key that asks for a person.

/// What this device keeps for one PC: a key that never leaves the security chip
/// and signs only after Face ID, Touch ID or the passcode, and what the PC gave.
struct LockedAccess: Codable {
  let key: Data
  let pc: String

  #if os(tvOS)
  static func of(_ computer: Computer?) -> LockedAccess? { nil }
  #else
  private static func item(_ id: String) -> [String: Any] {
    [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "Laminar.Locked.1",
     kSecAttrAccount as String: id]
  }
  static func of(_ computer: Computer?) -> LockedAccess? {
    guard let computer, computer.canSignIn else { return nil }
    let id = computer.id
    #if UI_TEST || (FIXTURE && targetEnvironment(simulator))
    return id.hasPrefix("locked-test") ? LockedAccess(key: Data(), pc: "") : nil
    #else
    var query = item(id)
    query[kSecReturnData as String] = true
    var value: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &value) == errSecSuccess, let data = value as? Data else { return nil }
    return try? JSONDecoder().decode(LockedAccess.self, from: data)
    #endif
  }
  func save(_ id: String) -> Bool {
    guard let data = try? JSONEncoder().encode(self) else { return false }
    Self.forget(id)
    var new = Self.item(id)
    new[kSecValueData as String] = data
    new[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
    return SecItemAdd(new as CFDictionary, nil) == errSecSuccess
  }
  static func forget(_ id: String) { SecItemDelete(item(id) as CFDictionary) }

  // The code and the switch have independent keys. Removing one must not
  // silently replace the other. Forget this one only with its pairing.
  private static func chipItem(_ id: String) -> [String: Any] {
    var query = item(id)
    query[kSecAttrService as String] = "Laminar.Prompts.1"
    return query
  }
  static func unpair(_ id: String) {
    forget(id)
    SecItemDelete(chipItem(id) as CFDictionary)
  }
  static func chip(_ id: String, context: LAContext, create: Bool) -> SecureEnclave.P256.Signing.PrivateKey? {
    #if UI_TEST || (FIXTURE && targetEnvironment(simulator))
    return nil
    #else
    guard SecureEnclave.isAvailable else { return nil }
    var query = chipItem(id)
    query[kSecReturnData as String] = true
    var value: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &value)
    if status == errSecItemNotFound && create {
      guard let key = try? newKey() else { return nil }
      var new = chipItem(id)
      new[kSecValueData as String] = key.dataRepresentation
      new[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
      if SecItemAdd(new as CFDictionary, nil) == errSecSuccess { return key }
      return chip(id, context: context, create: false)
    }
    guard status == errSecSuccess, let data = value as? Data else { return nil }
    return try? .init(dataRepresentation: data, authenticationContext: context)
    #endif
  }
  static func offer(_ id: String, to live: OpaquePointer) {
    let context = LAContext()
    context.interactionNotAllowed = true
    guard let key = Session.withoutQuestions({ chip(id, context: context, create: true) }) else {
      var why: NSError?
      if !SecureEnclave.isAvailable || !LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: &why) && why?.code == LAError.passcodeNotSet.rawValue {
        live_person_key(live, nil, 0)
      }
      return
    }
    key.publicKey.derRepresentation.withUnsafeBytes {
      live_person_key(live, $0.bindMemory(to: UInt8.self).baseAddress, $0.count)
    }
  }

  #endif

  enum Route {
    case off, paired, code, changed

    static func choose(_ result: Int32, code: @autoclosure () -> Bool) -> Route {
      switch result {
      case 1: return .paired
      case 0: return code() ? .code : .off
      case -1: return .changed
      default: return .off
      }
    }
  }

  // Keep the credential out of Swift strings, including while checking the row.
  static func withMac<R>(_ computer: Computer, prompt: Bool = false, _ use: (Int32, UnsafePointer<CChar>) -> R) -> R {
    withUnsafeTemporaryAllocation(of: CChar.self, capacity: 1024) { buffer in
      let out = buffer.baseAddress!
      defer { _ = memset_s(out, buffer.count, 0, buffer.count) }
      #if UI_TEST
      let preview: String? = argument("--computers-preview") ?? computer.id
      #elseif FIXTURE && targetEnvironment(simulator)
      let preview = argument("--computers-preview")
      #else
      let preview: String? = nil
      #endif
      if let example = preview {
        out.initialize(to: 0)
        return use(example == "mac-login-on" ? 1 : example == "mac-login-changed" ? -1 : 0, out)
      }
      let result: Int32 = Session.secret(computer.id)?.withUnsafeBytes {
        let saved = $0.bindMemory(to: UInt8.self).baseAddress
        return prompt ? live_locked_prompt(saved, $0.count, out, buffer.count) : live_locked_mac(saved, $0.count, out, buffer.count)
      } ?? 0
      return use(result, out)
    }
  }

  static func route(_ computer: Computer, prompt: Bool = false) -> Route {
    guard computer.canSignIn else { return .off }
    return withMac(computer, prompt: prompt) { result, _ in
      Route.choose(result == -3 ? 0 : result, code: of(computer) != nil)
    }
  }

  static func available(_ computer: Computer?, prompt: Bool) -> Bool {
    guard let computer else { return false }
    let route = route(computer, prompt: prompt)
    return route == .paired || route == .code
  }

  /// The login window can answer before the host starts.
  static func answers(_ computer: Computer, route: Route, hosts: [String]) async -> Bool {
    #if UI_TEST
    return route == .paired || route == .code
    #else
    struct Kept: Decodable { struct PC: Decodable { let port: UInt16 }; let pc: PC }
    let number: UInt16
    if route == .paired {
      number = 8795  // The only port live_locked_mac accepts.
    } else {
      guard route == .code, let access = of(computer),
        let saved = try? JSONDecoder().decode(Kept.self, from: Data(access.pc.utf8)) else { return false }
      number = saved.pc.port
    }
    guard let port = NWEndpoint.Port(rawValue: number) else { return false }
    for host in hosts {
      let tcp = NWConnection(host: NWEndpoint.Host(host), port: port, using: .tcp)
      let up = await withCheckedContinuation { (done: CheckedContinuation<Bool, Never>) in
        var said = false
        func say(_ up: Bool) { if !said { said = true; done.resume(returning: up); tcp.cancel() } }
        tcp.stateUpdateHandler = {
          switch $0 {
          case .ready: say(true)
          case .setup, .preparing: break
          default: say(false)
          }
        }
        tcp.start(queue: .main)
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { say(false) }
      }
      if up { return true }
    }
    return false
    #endif
  }

  #if !os(tvOS)
  static var possible: Bool {
    #if UI_TEST || (FIXTURE && targetEnvironment(simulator))
    true
    #else
    SecureEnclave.isAvailable
    #endif
  }
  static func newKey() throws -> SecureEnclave.P256.Signing.PrivateKey {
    guard let rules = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                                                      [.privateKeyUsage, .userPresence], nil)
    else { throw LAError(.passcodeNotSet) }
    return try .init(accessControl: rules)
  }
  #endif
}

extension Computer {
  var canSignIn: Bool { mac == true || windows == true }
  var reachTitle: String {
    mac == true ? T("Sign in remotely") : T("Use \(title) when it’s locked")
  }

  var loginChanged: String {
    T("\(title) looks like a different computer. Remove it here and pair again to sign in remotely.")
  }
  var loginOff: String { T("Turn on “Sign in remotely” in Laminar on \(title).") }

  /// An address without its port, as the second connection has its own.
  static func bare(_ address: String) -> String {
    if address.hasPrefix("[") { return String(address.dropFirst().prefix { $0 != "]" }) }
    let parts = address.split(separator: ":", omittingEmptySubsequences: false)
    return parts.count == 2 ? String(parts[0]) : address
  }
  /// Where to look for it: the address that answered last, then the others.
  func bares(_ answered: String) -> [String] {
    var seen = Set<String>()
    return ([answered] + candidates).filter { !$0.isEmpty }.map(Self.bare).filter { seen.insert($0).inserted }
  }
}

/// How it ended (LockedEnd in the core).
enum LockedOver {
  case stopped, unreachable, refused, lost, disagreed, busy, joined, wrongCode, slow, changed
  init(_ end: Int32) {
    self = switch UInt32(end) {
    case LockedEnd_Unreachable.rawValue: .unreachable
    case LockedEnd_Refused.rawValue: .refused
    case LockedEnd_Lost.rawValue: .lost
    case LockedEnd_Disagreed.rawValue: .disagreed
    case LockedEnd_Busy.rawValue: .busy
    case LockedEnd_Joined.rawValue: .joined
    case LockedEnd_WrongCode.rawValue: .wrongCode
    case LockedEnd_Slow.rawValue: .slow
    default: .stopped
    }
  }
}

/// One run of live_locked_open or live_locked_join, on a thread of its own.
/// What it hears goes to `tell` on the main thread, in order.
private final class LockedRun: @unchecked Sendable {
  enum Heard {
    case code(String), ready, begin(kind: Int32, CGSize), picture(UInt32, CGImage), gone, nothing(Int32)
    case over(LockedOver, String)
  }
  private let live = live_locked_new()!
  #if !os(tvOS)
  private let context = LAContext()
  #endif
  /// Held while `live` is used from other threads than its own.
  private let gate = NSLock()
  private var freed = false
  private let input = DispatchQueue(label: "locked.input", qos: .userInteractive)
  var tell: @MainActor (Heard) -> Void
  #if !os(tvOS)
  private var key: SecureEnclave.P256.Signing.PrivateKey?
  #endif
  /// The PC asked for a signature, and the key isn't here any more.
  private var lost = false
  private var canvas: CGContext?
  private let reason: String

  init(reason: String, tell: @escaping @MainActor (Heard) -> Void = { _ in }) {
    (self.reason, self.tell) = (reason, tell)
  }
  private func say(_ heard: Heard) {
    DispatchQueue.main.async { [self] in MainActor.assumeIsolated { tell(heard) } }
  }
  private func start(_ body: @escaping () -> (LockedOver, String)) {
    let thread = Thread { [self] in
      let (end, kept) = body()
      gate.withLock { freed = true }
      // Nobody is inside any more: `use` holds the gate for as long as it is.
      live_locked_free(live)
      say(.over(end, kept))
    }
    thread.qualityOfService = .userInteractive
    thread.start()
  }
  private static let call: LockedCall = { context, show, out, room in
    let me = Unmanaged<LockedRun>.fromOpaque(context!).takeUnretainedValue()
    return autoreleasepool { me.heard(show!.pointee, out, Int(room)) }
  }
  private var me: UnsafeMutableRawPointer { Unmanaged.passUnretained(self).toOpaque() }

  /// Tries the addresses in turn until one answers.
  func open(_ computer: Computer, at hosts: [String], prompt: Bool) {
    start { [self] in
      func dial(_ kept: UnsafePointer<CChar>) -> LockedOver {
        var end = LockedOver.unreachable
        for host in hosts where end == .unreachable {
          end = LockedOver(live_locked_open(live, kept, host, Self.call, me))
        }
        return end
      }
      do {
        let result: LockedOver? = LockedAccess.withMac(computer, prompt: prompt) { status, kept in
          switch status {
          case 1:
            #if !os(tvOS)
            // None on a device without a passcode when it was paired. The PC doesn't ask it to sign.
            if prompt { self.key = LockedAccess.chip(computer.id, context: context, create: false) }
            #endif
            let end = dial(kept)
            return lost ? .changed : end
          case 0, -3: return nil
          case -1: return .changed
          default: return .refused
          }
        }
        if let result { return (result, "") }
      }
      #if os(tvOS)
      return (.refused, "")
      #else
      guard let access = LockedAccess.of(computer),
        let key = try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: access.key, authenticationContext: context)
      else { return (.disagreed, "") }
      self.key = key
      return (access.pc.withCString(dial), "")
      #endif
    }
  }
  #if !os(tvOS)
  func join(_ host: String, name: String) {
    start { [self] in
      guard let key = try? LockedAccess.newKey(),
        let mine = try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: key.dataRepresentation, authenticationContext: context)
      else { return (.disagreed, "") }
      self.key = mine
      let der = [UInt8](key.publicKey.derRepresentation)
      var out = [CChar](repeating: 0, count: 4096)
      let end = LockedOver(live_locked_join(live, host, name, 0, der, der.count, Self.call, me, &out, out.count))
      guard end == .joined else { return (end, "") }
      let access = LockedAccess(key: key.dataRepresentation, pc: String(cString: out))
      guard let text = try? JSONEncoder().encode(access) else { return (.lost, "") }
      return (end, String(decoding: text, as: UTF8.self))
    }
  }
  #endif
  func stop() {
    #if !os(tvOS)
    // A question for a face or finger that is up goes away with it.
    context.invalidate()
    #endif
    gate.withLock { if !freed { live_locked_stop(live) } }
  }
  /// Not on the main thread: a PC that stops reading holds it for a moment.
  func act(_ what: @escaping (OpaquePointer) -> Int32, then: (@MainActor (Int32) -> Void)? = nil) {
    input.async { [self] in
      let answer = gate.withLock { freed ? 0 : what(live) }
      if let then { DispatchQueue.main.async { MainActor.assumeIsolated { then(answer) } } }
    }
  }

  private func heard(_ show: LockedShow, _ out: UnsafeMutablePointer<UInt8>?, _ room: Int) -> Int {
    let bytes = show.n > 0 ? Data(bytes: show.bytes, count: Int(show.n)) : Data()
    switch UInt32(show.what) {
    case LockedWhat_Code.rawValue: say(.code(String(decoding: bytes, as: UTF8.self)))
    #if !os(tvOS)
    case LockedWhat_Sign.rawValue:
      context.localizedReason = reason
      guard let key else {
        lost = true
        return 0
      }
      guard let der = try? key.signature(for: bytes).derRepresentation, der.count <= room, let out else { return 0 }
      der.copyBytes(to: out, count: der.count)
      return der.count
    #endif
    case LockedWhat_Ready.rawValue: say(.ready)
    case LockedWhat_Begin.rawValue:
      canvas = CGContext(data: nil, width: Int(show.width), height: Int(show.height), bitsPerComponent: 8, bytesPerRow: 0,
                         space: CGColorSpace(name: CGColorSpace.sRGB)!,
                         bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
      say(.begin(kind: show.kind, CGSize(width: Int(show.width), height: Int(show.height))))
    case LockedWhat_Part.rawValue:
      if let canvas, let source = CGImageSourceCreateWithData(bytes as CFData, nil),
        let image = CGImageSourceCreateImageAtIndex(source, 0, nil) {
        canvas.interpolationQuality = .none
        canvas.draw(image, in: CGRect(x: Int(show.x), y: canvas.height - Int(show.y) - image.height,
                                      width: image.width, height: image.height))
      }
      if show.last != 0, let image = canvas?.makeImage() { say(.picture(show.picture, image)) }
    case LockedWhat_Gone.rawValue: say(.gone)
    case LockedWhat_Nothing.rawValue: say(.nothing(show.kind))
    default: break
    }
    return 0
  }
}

/// The connection to one PC's locked screens, and what is on it now.
@MainActor final class LockedLink: ObservableObject {
  enum Kind: Int32 { case prompt = 1, lock, signIn }
  nonisolated init() {}
  /// Its page is on the screen, from the press on the notice until it's closed.
  @Published private(set) var open = false {
    didSet { if oldValue && !open && !asked { closed = Date() } }
  }
  @Published private(set) var kind: Kind?
  @Published private(set) var size = CGSize.zero
  private(set) var prompt: CGRect?
  @Published private(set) var picture: CGImage? {
    didSet {
      if picture == nil { prompt = nil }
      else if kind == .prompt, let picture, oldValue == nil { prompt = promptArea(picture) }
    }
  }
  /// The picture has been up for half a second, so answers count.
  @Published private(set) var ready = false
  /// Something new came after the person had already seen one.
  @Published private(set) var again = false
  /// Why there is no page, or what the last press did.
  private var report = 0
  @Published var says = "" { didSet { report += 1 } }
  @Published var password = ""
  /// The PC let this device in, and it stays for the prompts that follow.
  @Published private(set) var seated = false
  /// It has let us in, and there is nothing to show.
  var waits: Bool { open && seated && kind == nil }
  private(set) var number: UInt32 = 0
  private var run: LockedRun?
  /// Of the computer that what is typed goes to.
  private(set) var name = ""
  /// The computer that `run` belongs to. No other one's page ever uses it.
  private(set) var place = ""
  private var mac = false
  private(set) var paired = false
  private(set) var prompting = false
  private var seen = false
  private var cleared = false
  /// The last page was a prompt, without a local password field.
  private var asked = false
  /// When the page closed, or the last key after that.
  private var closed: Date?
  /// Whether a key that is pressed now is not for the session: the page is open, or
  /// it closed in the middle of a password. Until the fingers have stopped for a second.
  func keeps() -> Bool {
    if open { return true }
    guard let last = closed, -last.timeIntervalSinceNow < 1 else { closed = nil; return false }
    closed = Date()
    return true
  }
  /// A session starts. Connecting takes a while, and the fingers may not have stopped since.
  func starts() {
    if let last = closed, -last.timeIntervalSinceNow < 60 { closed = Date() }
  }
  /// What the open session says: the PC is locked, or shows its desktop. Nil without a session.
  private var locked: Bool?
  /// The lock screen went and the PC is still locked: its clock is back.
  private var back = false
  /// The desktop is back or someone has signed in.
  var done: (() -> Void)?

  func show(_ computer: Computer, at answered: String, locked: Bool? = nil, prompt: Bool = false) {
    // The ordinary Mac host shows its own lock screen.
    guard locked == nil || computer.windows == true && computer.mac != true else { return }
    let route = LockedAccess.route(computer, prompt: prompt)
    if paired != (route == .paired) || prompting != prompt { stop() }
    prompting = prompt
    paired = route == .paired
    if place != Self.place(of: computer) || mac != (computer.mac == true) { stop() }
    if !open { (password, asked) = ("", kind == .prompt) }
    (says, open, self.locked) = ("", true, locked)
    guard run == nil else { return soon() }
    (name, place, mac) = (computer.title, Self.place(of: computer), computer.mac == true)
    switch route {
    case .off: return end(.refused)
    case .changed: return end(.changed)
    default: break
    }
    #if os(macOS)  // macOS puts "Laminar is trying to" before it.
    let run = LockedRun(reason: mac ? T("sign in") : T("unlock \(name) or answer its prompts"))
    #else
    let run = LockedRun(reason: mac ? T("Sign in") : T("Unlock \(name) or answer its prompts"))
    #endif
    run.tell = { [weak self, weak run] in
      // One that was stopped has nothing more to say, also not about the next one.
      guard let self, let run, self.run === run else { return }
      self.heard($0)
    }
    self.run = run
    #if !UI_TEST
    run.open(computer, at: computer.bares(answered), prompt: prompt)
    #endif
  }
  /// The page goes, the place stays until the session ends or the PC says so.
  func close() {
    (open, password) = (false, "")
    if paired || mac || !seated { stop() }
  }
  func stop() {
    run?.stop()
    run = nil
    clear()
    (open, seated, says, place) = (false, false, "", "")
  }
  /// The same entry can be paired with another PC later, so both count.
  private static func place(of computer: Computer) -> String { "\(computer.id) \(computer.pinID ?? "")" }
  /// Another computer is chosen, or this one is forgotten.
  func leave(unless computer: Computer?) {
    if !place.isEmpty, computer.map(Self.place) != place { stop() }
  }
  private func leave() {
    if paired || mac { stop() }
    else { clear(); open = false }
    done?()
  }
  /// Nobody has a session, and there is no screen to sign in on either.
  private func soon() {
    Task { [weak self, weak run] in
      try? await Task.sleep(for: .seconds(6))
      guard let self, let run, self.run === run, self.locked == nil, self.waits else { return }
      self.leave()
    }
  }
  /// With the desktop back there is nothing to wait for. A second later, as a
  /// session that connects again begins without knowing. Nor once the session is
  /// lost (nil), as nothing takes the clock away then.
  func told(locked: Bool?) {
    self.locked = locked
    if locked == nil { soon() }
    guard locked == false && waits else { return }
    Task { [weak self] in
      try? await Task.sleep(for: .seconds(1))
      if let self, self.locked == false, self.waits { self.leave() }
    }
  }
  private func clear() {
    buttons.removeAll()
    (kind, picture, ready, again, password, seen, cleared, back) = (nil, nil, false, false, "", false, false, false)
  }

  private func heard(_ what: LockedRun.Heard) {
    if case .over(let end, _) = what { return self.end(end) }
    switch what {
    case .ready:
      seated = true
      // The desktop came back while the device still asked for a face.
      if locked == false && waits { leave() }
      soon()
    case .begin(let kind, let size):
      buttons.removeAll()
      // What was typed for the screen before could go to another one.
      // The lock screen is the same one after its clock.
      if !back || kind != Kind.lock.rawValue { password = "" }
      (picture, ready, back, asked) = (nil, false, false, kind == Kind.prompt.rawValue)
      says = ""
      again = seen && kind == Kind.prompt.rawValue
      (self.kind, self.size) = (Kind(rawValue: kind), size)
    case .picture(let number, let image): (self.number, picture) = (number, image)
    case .gone:
      // Windows goes back to its clock when nobody types for half a minute.
      guard open && locked == true && kind == .lock else { return leave() }
      let typed = password
      clear()
      (password, back) = (typed, true)
    case .nothing(let why):
      switch why {
      case 3:
        (password, back) = ("", false)
        over(saying: T("\(name) can’t show this screen"), T("Someone needs to respond at \(name)."))
      case 2: says = T("\(name) didn’t accept that")
      case 1 where kind == .prompt: says = T("Nothing was pressed")
      default: break
      }
    case .over, .code: break
    }
  }
  private func end(_ end: LockedOver) {
    run = nil
    let (shown, signingIn) = (open, kind == .signIn)
    clear()
    (open, seated) = (false, false)
    guard shown else { return }
    switch end {
    case .unreachable: over(saying: T("Can’t reach \(name)"), T("It may be off or on another network."))
    case .changed where prompting: over(saying: T("Remove this computer and pair again."))
    case .changed: over(saying: T("\(name) looks like a different computer. Remove it here and pair again to sign in remotely."))
    case .refused where mac || paired: over(saying: T("This \(Self.device) is no longer allowed"), T("Turn on “Sign in remotely” in Laminar on \(name)."))
    case .refused: over(saying: T("This \(Self.device) is no longer allowed"), T("Set it up again here."))
    case .busy: over(saying: T("Another device is using this screen"))
    // The login window can disappear with its connection.
    case .lost where signingIn: done?()
    case .lost: over(saying: T("Lost connection to \(name)"))
    default: break
    }
  }
  private func over(saying first: String, _ second: String = "") {
    open = false
    says = second.isEmpty ? first : first + "\n" + second
  }
  static var device: String {
    #if os(macOS)
    T("Mac")
    #elseif os(tvOS)
    "Apple TV"
    #else
    UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
    #endif
  }

  /// This picture is on the glass now.
  func shown(_ number: UInt32) {
    seen = true
    run?.act({ live_locked_shown($0, number); return 1 })
    guard !ready else { return }
    // The rule and its clock are in the core (LOOK); this updates the page and its accessibility actions.
    Task { [weak self] in
      for _ in 0..<20 {
        try? await Task.sleep(for: .milliseconds(60))
        guard let self, !self.ready, self.picture != nil else { return }
        self.run?.act({ live_locked_ready($0) }) { if $0 == 1 { self.nowReady() } }
      }
    }
  }
  private func nowReady() {
    guard !ready, let kind else { return }
    ready = true
    // The clock lies over the password. A click beside everything takes it away.
    if !mac && kind != .prompt && !cleared {
      cleared = true
      click(CGPoint(x: size.width * 0.2, y: size.height * 0.4))
    }
  }
  func answer(_ yes: Bool) {
    says = ""
    run?.act({ live_locked_answer($0, yes ? 1 : 0) })
  }
  func sendPassword() {
    let text = password
    guard !text.isEmpty else { return }
    says = ""
    run?.act({ live_locked_type($0, text, 1) }) { [weak self] in
      if $0 == 1 { self?.password = "" }
      if $0 < 0 { self?.says = T("Can’t type this password remotely") }
    }
  }
  private var buttons: Set<Bool> = []
  private func inside(_ at: CGPoint) -> Bool {
    at.x >= 0 && at.y >= 0 && at.x < size.width && at.y < size.height
  }
  func down(_ at: CGPoint, right: Bool) {
    if ready && inside(at) { buttons.insert(right) } else { buttons.remove(right) }
  }
  func began(right: Bool) -> Bool { buttons.remove(right) != nil }

  func click(_ at: CGPoint, right: Bool = false, twice: Bool = false) {
    guard inside(at) else { return }
    let before = report
    run?.act({ live_locked_click($0, UInt16(at.x), UInt16(at.y), right ? 1 : 0, twice ? 1 : 0) }) { [weak self] sent in
      if let self, sent == 1, self.kind == .prompt, self.report == before { self.says = "" }
    }
  }
  func turn(_ at: CGPoint, _ steps: Int) {
    guard at.x >= 0, at.y >= 0, at.x < size.width, at.y < size.height, steps != 0 else { return }
    run?.act({ live_locked_turn($0, UInt16(at.x), UInt16(at.y), Int8(clamping: steps)) })
  }

  #if UI_TEST
  /// The PC shows one of its screens, or it has gone again.
  func hears(_ kind: Kind?) { heard(kind != nil ? .begin(kind: kind!.rawValue, CGSize(width: 8, height: 8)) : .gone) }
  func letIn() { heard(.ready) }
  func late() { heard(.nothing(1)) }
  func lose() { end(.lost) }
  #endif
  #if UI_TEST
  /// Which connection answers now.
  var connection: AnyObject? { run }
  #endif
  #if UI_TEST || FIXTURE
  func preview(_ kind: Kind, _ picture: CGImage, name: String, ready: Bool = true, again: Bool = false, password: String = "") {
    (self.kind, self.picture, self.name, self.ready, self.again, self.password) = (kind, picture, name, ready, again, password)
    (size, open, seated) = (CGSize(width: picture.width, height: picture.height), true, true)
  }
  #endif
}

/// The part of a permission prompt's picture with the prompt in it: everything
/// connected that has the colour of its middle, and the title above. Windows
/// dims the rest. Nil when that isn't clear.
func promptArea(_ image: CGImage) -> CGRect? {
  let step = max(1, image.width / 480)
  let (w, h) = (image.width / step, image.height / step)
  guard w > 40, h > 40, let c = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
    space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
  else { return nil }
  c.interpolationQuality = .none
  c.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
  guard let px = c.data?.assumingMemoryBound(to: UInt32.self) else { return nil }
  func near(_ a: UInt32, _ b: UInt32) -> Bool {
    [0, 8, 16].allSatisfy { abs(Int(a >> $0 & 255) - Int(b >> $0 & 255)) <= 8 }
  }
  // The most common colour around the middle.
  var count = [UInt32: Int]()
  for y in (h / 2 - h / 16)..<(h / 2 + h / 16) { for x in (w / 2 - w / 32)..<(w / 2 + w / 32) { count[px[y * w + x] & 0xf8f8f8, default: 0] += 1 } }
  guard let body = count.max(by: { $0.value < $1.value })?.key,
    let first = (0..<(w * h)).filter({ near(px[$0], body) }).min(by: {
      func far(_ i: Int) -> Int { abs(i % w - w / 2) + abs(i / w - h / 2) }
      return far($0) < far($1)
    }) else { return nil }
  var (seen, next) = ([Bool](repeating: false, count: w * h), [first])
  seen[first] = true
  var (left, right, top, bottom) = (first % w, first % w, first / w, first / w)
  while let i = next.popLast() {
    let (x, y) = (i % w, i / w)
    (left, right, top, bottom) = (min(left, x), max(right, x), min(top, y), max(bottom, y))
    for (a, b) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] where a >= 0 && b >= 0 && a < w && b < h {
      let j = b * w + a
      if !seen[j] && near(px[j], body) { seen[j] = true; next.append(j) }
    }
  }
  let (wide, high) = (right - left + 1, bottom - top + 1)
  // Around the middle, no thin strip, and not the whole screen.
  guard wide * 10 > w, high * 10 > h, wide * 10 < w * 9, left < w / 2, right > w / 2 else { return nil }
  // Above it is the title, and below it the row with the answers, both in
  // another colour: they go on for as long as the two sides look the same.
  func same(_ y: Int) -> Bool { y >= 0 && y < h && near(px[y * w + left + 3], px[y * w + right - 3]) }
  let (highest, lowest) = (top - wide / 2, bottom + wide / 2)
  while top > highest && same(top - 1) { top -= 1 }
  while bottom < lowest && same(bottom + 1) { bottom += 1 }
  let all = CGRect(x: left - 3, y: top - 3, width: wide + 6, height: bottom - top + 7)
    .intersection(CGRect(x: 0, y: 0, width: w, height: h))
  return CGRect(x: all.minX * CGFloat(step), y: all.minY * CGFloat(step), width: all.width * CGFloat(step), height: all.height * CGFloat(step))
}

#if !os(tvOS)
/// What the notice says now, if anything. In the place of what else is said
/// at the bottom, above the bar.
struct LockedSays: View {
  @ObservedObject var link: Link
  @ObservedObject var locked: LockedLink
  @State private var hidden = false
  @State private var allowed: Bool?
  var body: some View {
    Group {
      if !link.macSession && !locked.open {
        if !locked.says.isEmpty {
          LockedNotice(text: locked.says, act: {}, dismiss: { locked.says = "" })
        } else if link.windowsLocked && !hidden {
          let allowed = allowed ?? LockedAccess.available(link.selected, prompt: link.hostAsks)
          LockedNotice(text: link.hostAsks ? link.permissionNotice(allowed ? .allowed : .connected) : T("\(link.hostName) is locked"),
                       action: !allowed ? nil : link.hostAsks ? T("Answer here") : T("Unlock here"),
                       act: { link.showLocked() }, dismiss: { hidden = true })
        } else if link.adminFront && !hidden {
          LockedNotice(text: link.adminNotice, act: {}, dismiss: { hidden = true })
            .padding(.bottom, 48)  // the taskbar stays free
        }
      }
    }
    .onChange(of: link.windowsLocked, initial: true) {
      hidden = false
      allowed = link.windowsLocked ? LockedAccess.available(link.selected, prompt: link.hostAsks) : nil
      if !link.windowsLocked { locked.says = "" }
    }
    .onChange(of: link.hostAsks) {
      hidden = false
      allowed = nil
      if link.windowsLocked && link.hostAsks != locked.prompting && locked.paired && locked.open { locked.close() }
    }
    .onReceive(NotificationCenter.default.publisher(for: Session.savedPairing).receive(on: RunLoop.main)) { _ in allowed = nil }
    .onChange(of: link.adminFront) { hidden = false }
  }
}

/// "gamepc is asking for permission  [Answer here]  x", over the stream.
struct LockedNotice: View {
  let text: String
  var action: String?
  let act: () -> Void
  let dismiss: () -> Void
  var body: some View {
    HStack(spacing: 14) {
      let lines = text.split(separator: "\n", maxSplits: 1)
      VStack(alignment: .leading, spacing: 2) {
        Text(lines.first ?? "").fixedSize(horizontal: false, vertical: true)
        if lines.count > 1 { Text(lines[1]).font(.subheadline).foregroundStyle(Color.haze) }
      }
      if let action {
        Button(action: act) {
          Text(action).fontWeight(.semibold).foregroundStyle(Color.abyss).lineLimit(1).fixedSize()
            .padding(.horizontal, 15).padding(.vertical, 8)
            .background(Color.flow, in: Capsule()).contentShape(Capsule())
        }.buttonStyle(.plain)
      }
      Button(action: dismiss) {
        Image(systemName: "xmark").font(.callout.weight(.semibold)).foregroundStyle(Color.haze)
          .frame(width: 28, height: 32).contentShape(Rectangle())
      }.buttonStyle(.plain).accessibilityLabel(T("Dismiss"))
    }
    .font(.callout.weight(.medium)).foregroundStyle(Color.mist)
    .padding(.leading, 18).padding(.trailing, 10).padding(.vertical, 8)
    #if os(macOS)
    .modifier(BarGlass(shape: RoundedRectangle(cornerRadius: 24)))
    #else
    // Its second line has to be readable over a white window, too.
    .glassEffect(.regular.tint(.black.opacity(0.6)), in: RoundedRectangle(cornerRadius: 26))
    #endif
    .environment(\.colorScheme, .dark)
    .accessibilityElement(children: .contain)
  }
}

/// At 627 pt wide, a 32-high button on a 456-wide prompt is 44 pt high.
func promptZoom(_ area: CGRect, in page: CGSize, whole: CGFloat) -> CGFloat {
  max(whole, min(min(page.width, 627) / area.width, page.height / area.height))
}

/// Keep the stream's fit unless the mark would reach Windows' title.
func promptInset(_ size: CGSize, _ area: CGRect?, in page: CGSize, touch: Bool, clearance: CGFloat) -> CGFloat {
  guard let area, size.width > 0, size.height > 0 else { return clearance }
  let fit = min(page.width / size.width, page.height / size.height)
  let gap = touch ? (page.height - area.height * promptZoom(area, in: page, whole: fit)) / 2
    : page.height / 2 - (size.height / 2 - area.minY) * fit
  return gap < clearance ? clearance : 0
}

struct LockedPage: View {
  @ObservedObject var locked: LockedLink
  let name: String
  @FocusState private var typing: Bool
  #if os(macOS)
  private let isTouch = false
  private let ground = Color.abyss
  #else
  private let isTouch = true
  private let ground = Color.black
  #endif
  private var asks: Bool { locked.kind == .prompt }

  @State private var pillHeight: CGFloat = 0
  var body: some View {
    Group {
      if asks {
        GeometryReader { page in
          let inset = promptInset(locked.size, locked.prompt, in: page.size, touch: isTouch,
            clearance: max(big ? 80 : 68, pillHeight + 18))
          picture.padding(.top, inset)
            #if os(iOS)
            .ignoresSafeArea(.container, edges: .horizontal)
            #endif
            .overlay(alignment: .top) {
              mark().padding(.leading, 14).padding(.trailing, 4).padding(.vertical, 3)
                .background(Color(white: 0.13), in: Capsule())
                .overlay { Capsule().stroke(Color.white.opacity(0.2)) }
                .contentShape(Capsule()).onTapGesture {}
                .padding(.horizontal, 8).padding(.vertical, 8)
                // The hand does not distinguish consent from a password prompt.
                .frame(maxWidth: .infinity).background(ground)
                .background {
                  // Reserve the words for the picture only. The pill hugs its visible text.
                  mark(reserve: true).padding(.leading, 14).padding(.trailing, 4).padding(.vertical, 3)
                    .padding(.horizontal, 8).fixedSize(horizontal: false, vertical: true).hidden()
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { pillHeight = $0 }
                }
                .contentShape(Rectangle()).onTapGesture {}
            }
        }
      } else {
        VStack(spacing: 0) {
          mark().padding(.horizontal, 20).padding(.vertical, 12)
          picture
          Group { if locked.kind != nil { field } }.padding(.horizontal, 20).padding(.vertical, 14)
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
    .background(ground).foregroundStyle(Color.mist).environment(\.colorScheme, .dark)
    .onChange(of: locked.kind, initial: true) { typing = locked.kind != nil && !asks }
    .onChange(of: locked.ready) { if locked.ready && !asks { typing = true } }
  }
  private var picture: some View {
    ZStack {
      if let image = locked.picture {
        LockedPicture(locked: locked, picture: image, number: locked.number)
          .overlay { if asks && !locked.ready { Color.black.opacity(0.5).allowsHitTesting(false) } }
          .accessibilityElement().accessibilityLabel(asks ? T("The permission prompt") : T("The sign-in screen"))
          .accessibilityActions {
            if asks && locked.ready {
              Button(T("Yes")) { locked.answer(true) }
              Button(T("No")) { locked.answer(false) }
            }
          }
      } else {
        FlowMark(state: .reconnecting, height: 20)
      }
    }.frame(maxWidth: .infinity, maxHeight: .infinity)
  }
  private func mark(reserve: Bool = false) -> some View {
    HStack(spacing: asks ? 8 : 12) {
      Image(systemName: "checkmark.shield").font(asks ? .body : .title2).foregroundStyle(Color.flow).accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 1) {
        Text(locked.kind == nil ? T("Waiting for \(name)…") : asks ? T("\(name)’s real permission prompt") : T("\(name)’s real sign-in screen"))
          .font(asks ? .subheadline.weight(.semibold) : .headline).lineLimit(2).minimumScaleFactor(0.8)
        let more = locked.again && !locked.ready ? T("Check the prompt again before you answer.") : locked.says
        if reserve {
          ZStack {
            Text(T("Check the prompt again before you answer."))
            Text(T("Nothing was pressed"))
            Text(T("\(name) didn’t accept that"))
          }.font(.subheadline)
        } else if !more.isEmpty { Text(more).font(.subheadline).foregroundStyle(Color.haze) }
      }
      if !asks { Spacer(minLength: 8) }
      Button { locked.close() } label: {
        Image(systemName: "xmark").font(.body.weight(.semibold)).foregroundStyle(Color.haze)
          .frame(width: 36, height: 36).contentShape(Rectangle())
      }.buttonStyle(.plain).accessibilityLabel(T("Close"))
    }
  }
  private var field: some View {
    HStack(spacing: 8) {
      SecureField(T("Password for \(name)"), text: $locked.password, prompt: Text(T("Password for \(name)")).foregroundStyle(Color.haze))
        .textFieldStyle(.plain).focused($typing).font(.body).submitLabel(.send).onSubmit { send() }
        #if os(iOS)
        .textInputAutocapitalization(.never).autocorrectionDisabled()
        // The keyboard would offer this device's saved passwords for a website.
        .textContentType(.oneTimeCode)
        #endif
      Button { send() } label: {
        Image(systemName: "arrow.up").font(.body.weight(.bold)).foregroundStyle(Color.abyss)
          .frame(width: big ? 38 : 28, height: big ? 38 : 28).background(Color.flow, in: Circle())
      }.buttonStyle(.plain).disabled(locked.password.isEmpty || !locked.ready).accessibilityLabel(T("Send"))
    }
    .padding(.leading, 16).padding(.trailing, 6).padding(.vertical, 6)
    .background(Color.surface, in: RoundedRectangle(cornerRadius: big ? 18 : 10))
    .overlay { RoundedRectangle(cornerRadius: big ? 18 : 10).stroke(Color.flow, lineWidth: 2) }
    .frame(maxWidth: big ? 460 : 360)
  }
  private var big: Bool {
    #if os(macOS)
    false
    #else
    true
    #endif
  }
  private func send() { if locked.ready { locked.sendPassword() } }
}
#if os(macOS)
struct LockedPicture: NSViewRepresentable {
  let locked: LockedLink
  let picture: CGImage
  let number: UInt32
  func makeNSView(context: Context) -> Canvas { Canvas(locked) }
  func updateNSView(_ view: Canvas, context: Context) { view.show(picture, number) }
  final class Canvas: NSView {
    private let locked: LockedLink
    private var number: UInt32?
    private var size = CGSize.zero
    private var wheel: CGFloat = 0
    init(_ locked: LockedLink) {
      self.locked = locked
      super.init(frame: .zero)
      wantsLayer = true
      layer?.contentsGravity = .resizeAspect
      layer?.minificationFilter = .trilinear
    }
    required init?(coder: NSCoder) { nil }
    override var isFlipped: Bool { true }
    func show(_ picture: CGImage, _ number: UInt32) {
      guard self.number != number else { return }
      (self.number, size) = (number, CGSize(width: picture.width, height: picture.height))
      CATransaction.begin()
      CATransaction.setDisableActions(true)
      CATransaction.setCompletionBlock { [locked] in DispatchQueue.main.async { locked.shown(number) } }
      layer?.contents = picture
      CATransaction.commit()
    }
    private func spot(_ event: NSEvent) -> CGPoint {
      let at = convert(event.locationInWindow, from: nil)
      let scale = min(bounds.width / size.width, bounds.height / size.height)
      return CGPoint(x: (at.x - (bounds.width - size.width * scale) / 2) / scale,
                     y: (at.y - (bounds.height - size.height * scale) / 2) / scale)
    }
    // A click that only brings the window forward isn't one for the PC.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { false }
    override func mouseDown(with event: NSEvent) { locked.down(spot(event), right: false) }
    override func rightMouseDown(with event: NSEvent) { locked.down(spot(event), right: true) }
    override func mouseUp(with event: NSEvent) {
      if locked.began(right: false) { locked.click(spot(event), twice: event.clickCount == 2) }
    }
    override func rightMouseUp(with event: NSEvent) {
      if locked.began(right: true) { locked.click(spot(event), right: true) }
    }
    override func scrollWheel(with event: NSEvent) {
      wheel += event.scrollingDeltaY / (event.hasPreciseScrollingDeltas ? 40 : 1)
      let steps = Int(wheel)
      wheel -= CGFloat(steps)
      locked.turn(spot(event), steps)
    }
  }
}
#elseif os(iOS)
/// Pinch and drag to look around, tap to click.
struct LockedPicture: UIViewRepresentable {
  let locked: LockedLink
  let picture: CGImage
  let number: UInt32
  func makeUIView(context: Context) -> Canvas { Canvas(locked) }
  func updateUIView(_ view: Canvas, context: Context) { view.show(picture, number) }
  final class Canvas: UIScrollView, UIScrollViewDelegate {
    private let locked: LockedLink
    private let image = UIView()
    private var number: UInt32?
    private var size = CGSize.zero
    private var laid = CGSize.zero
    private var prompt: CGRect?
    init(_ locked: LockedLink) {
      self.locked = locked
      super.init(frame: .zero)
      delegate = self
      (showsHorizontalScrollIndicator, showsVerticalScrollIndicator) = (false, false)
      contentInsetAdjustmentBehavior = .never
      image.layer.minificationFilter = .trilinear
      addSubview(image)
      image.isUserInteractionEnabled = true
      image.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tap)))
    }
    required init?(coder: NSCoder) { nil }
    func show(_ picture: CGImage, _ number: UInt32) {
      guard self.number != number else { return }
      let new = CGSize(width: picture.width, height: picture.height)
      let area = locked.kind == .prompt ? locked.prompt : nil
      if size != new || self.number == nil || prompt != area {
        size = new
        prompt = area
        clipsToBounds = true
        laid = .zero
        setNeedsLayout()
      }
      self.number = number
      CATransaction.begin()
      CATransaction.setDisableActions(true)
      CATransaction.setCompletionBlock { [locked] in DispatchQueue.main.async { locked.shown(number) } }
      image.layer.contents = picture
      CATransaction.commit()
    }
    override func layoutSubviews() {
      super.layoutSubviews()
      guard size.width > 0, bounds.width > 0 else { return }
      if laid != bounds.size {
        laid = bounds.size
        zoomScale = 1
        image.frame = CGRect(origin: .zero, size: size)
        contentSize = size
        let whole = min(bounds.width / size.width, bounds.height / size.height)
        let start: CGFloat
        if let prompt { start = promptZoom(prompt, in: bounds.size, whole: whole) }
        else if locked.kind == .prompt { start = whole }
        else { start = max(bounds.width / size.width, bounds.height / size.height) }
        (minimumZoomScale, maximumZoomScale) = (whole, start * 4)
        zoomScale = start
        let middle = prompt.map { CGPoint(x: $0.midX, y: $0.midY) } ?? CGPoint(x: size.width / 2, y: size.height / 2)
        center()
        contentOffset = CGPoint(
          x: min(max(-contentInset.left, middle.x * zoomScale - bounds.width / 2), max(-contentInset.left, contentSize.width - bounds.width)),
          y: min(max(-contentInset.top, middle.y * zoomScale - bounds.height / 2), max(-contentInset.top, contentSize.height - bounds.height)))
      }
    }
    private func center() {
      let (x, y) = (max(0, (bounds.width - contentSize.width) / 2), max(0, (bounds.height - contentSize.height) / 2))
      contentInset = UIEdgeInsets(top: y, left: x, bottom: y, right: x)
    }
    func viewForZooming(in scrollView: UIScrollView) -> UIView? { image }
    func scrollViewDidZoom(_ scrollView: UIScrollView) { center() }
    @objc private func tap(_ g: UITapGestureRecognizer) { locked.click(g.location(in: image)) }
  }
}
#endif

#if os(macOS)
struct LockedOverlay: View {
  let link: Link
  @ObservedObject var locked: LockedLink
  var body: some View {
    if locked.open {
      LockedPage(locked: locked, name: locked.name)
        .onDisappear { link.surface?.window?.makeFirstResponder(link.surface) }
    } else if !link.active && !locked.says.isEmpty {
      LockedNotice(text: locked.says, act: {}, dismiss: { locked.says = "" })
        .padding(16).frame(maxHeight: .infinity, alignment: .bottom)
    }
  }
}
#elseif os(iOS)
extension View {
  func lockedScreens(_ link: Link) -> some View { modifier(LockedCover(link: link, locked: link.lockedScreens)) }
}
private struct LockedCover: ViewModifier {
  let link: Link
  @ObservedObject var locked: LockedLink
  func body(content: Content) -> some View {
    content.fullScreenCover(isPresented: Binding(get: { locked.open }, set: { if !$0 { locked.close() } })) {
      LockedPage(locked: locked, name: locked.name)
    }
  }
}
#endif

/// On that PC's page: let this device in, or stop using it from here.
struct LockedRow: View {
  let computer: Computer
  @State private var allowed = false
  @State private var setting = false
  @State private var login = LockedAccess.Route.off
  @State private var prompts: Int32 = 0
  private func refresh() {
    let route = LockedAccess.route(computer)
    login = computer.windows == true && route == .code ? .off : route
    if computer.windows == true { prompts = LockedAccess.withMac(computer, prompt: true) { status, _ in status } }
  }
  var body: some View {
    if computer.canSignIn {
      LabeledContent {
        switch login {
        case .paired: Text(T("On"))
        case .changed where computer.windows == true: Text(T("Changed"))
        case .code:
          Menu(T("On")) {
            Button(T("Turn off"), role: .destructive) {
              LockedAccess.forget(computer.id)
              login = LockedAccess.route(computer)
            }
          }.fixedSize()
        default: Text(T("Off"))
        }
      } label: {
        Text(T("Sign in remotely"))
        if login == .off || login == .changed {
          Text(login == .changed ? computer.loginChanged : computer.loginOff).fixedSize(horizontal: false, vertical: true)
        }
      }
      .task(id: computer.id) { refresh() }
      .onReceive(NotificationCenter.default.publisher(for: Session.savedPairing).receive(on: RunLoop.main)) { _ in
        refresh()
      }
    }
    if computer.windows == true && (LockedAccess.possible || prompts != 0) {
      LabeledContent(T("Permission prompts")) {
        if prompts == 1 {
          Text(T("On"))
        } else if prompts == -1 {
          Text(T("Remove this computer and pair again."))
        } else if prompts == -3 && !allowed {
          Text(T("Off"))
        } else if allowed {
          Menu(T("On")) {
            if prompts == 0 { Button(T("Set up again")) { setting = true } }
            Button(T("Turn off"), role: .destructive) { LockedAccess.forget(computer.id); allowed = false }
          }.fixedSize()
        } else {
          Button(T("Set up")) { setting = true }
        }
      }
      .onAppear { allowed = LockedAccess.of(computer) != nil }
      .sheet(isPresented: $setting) { LockedSetup(computer: computer) { allowed = LockedAccess.of(computer) != nil } }
    }
  }
}

/// Letting this device in, once for each PC: the digits here, typed there.
struct LockedSetup: View {
  @Environment(\.dismiss) private var dismiss
  let computer: Computer
  let finished: () -> Void
  @StateObject private var joining = LockedJoining()
  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text(joining.title(computer.title)).font(.title3.weight(.semibold))
      if joining.end == nil && !joining.code.isEmpty {
        HStack(spacing: 18) {
          ForEach(Array(joining.code.enumerated()), id: \.offset) { Text(String($0.element)) }
        }.font(.system(size: 52, weight: .semibold, design: .rounded)).monospacedDigit()
          .accessibilityElement().accessibilityLabel(joining.code.map(String.init).joined(separator: " "))
      }
      Text(joining.text(computer)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      HStack {
        Spacer()
        if joining.end == .joined { Button(T("Done")) { dismiss() }.keyboardShortcut(.defaultAction) }
        else {
          Button(T("Cancel")) { dismiss() }.keyboardShortcut(.cancelAction)
          if joining.end != nil { Button(T("New code")) { joining.start(computer, finished) }.keyboardShortcut(.defaultAction) }
        }
      }
    }
    .padding(24)
    #if os(macOS)
    .frame(width: 460, alignment: .leading).fixedSize(horizontal: false, vertical: true)
    #else
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .presentationDetents([.medium])
    #endif
    .onAppear { joining.start(computer, finished) }
    .onDisappear { joining.stop() }
  }
}
@MainActor final class LockedJoining: ObservableObject {
  @Published private(set) var code = ""
  @Published private(set) var end: LockedOver?
  private var run: LockedRun?
  #if UI_TEST
  func preview(_ code: String, _ end: LockedOver? = nil) { (self.code, self.end) = (code, end) }
  #endif
  func start(_ computer: Computer, _ finished: @escaping () -> Void) {
    #if UI_TEST
    code = "4827"
    #else
    stop()
    (code, end) = ("", nil)
    guard let host = computer.candidates.first else { end = .unreachable; return }
    let run = LockedRun(reason: computer.reachTitle) { [weak self] in
      switch $0 {
      case .code(let digits): self?.code = digits
      case .over(var end, let kept):
        if end == .joined {
          let access = try? JSONDecoder().decode(LockedAccess.self, from: Data(kept.utf8))
          if access?.save(computer.id) != true { end = .lost }
          finished()
        }
        self?.end = end
        self?.run = nil
      default: break
      }
    }
    self.run = run
    run.join(Computer.bare(host), name: viewerName)
    #endif
  }
  func stop() {
    run?.stop()
    run = nil
  }
  func title(_ pc: String) -> String {
    switch end {
    case nil: T("Type this code on \(pc)")
    case .joined: T("\(pc) is ready")
    case .wrongCode: T("That code didn’t match")
    case .unreachable: T("Can’t reach \(pc)")
    default: T("That didn’t work")
    }
  }
  func text(_ computer: Computer) -> String {
    let pc = computer.title
    return switch end {
    case nil: T("At \(pc) itself, open Laminar, click Allow a device, and type this code.")
    case .joined: T("You can now unlock \(pc), sign in, and answer permission prompts from this \(LockedLink.device).")
    case .wrongCode: T("Get a new code and type it in Laminar on \(pc).")
    case .unreachable: T("It may be off or on another network.")
    case .slow: T("That took too long. Try again with a new code.")
    case .disagreed: T("This \(LockedLink.device) needs to verify it’s you with your face, fingerprint, or passcode.")
    default: T("Try again with a new code.")
    }
  }
}
#endif
