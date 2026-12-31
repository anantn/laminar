#if os(macOS)
import ApplicationServices
#endif
import Foundation
import os
import Security

func argument(_ flag: String) -> String? {
  let args = CommandLine.arguments
  guard let i = args.firstIndex(of: flag), i + 1 < args.count else { return nil }
  return args[i + 1]
}

typealias LiveSettings = Settings

final class Session {
  let handle: OpaquePointer
  var settings = Settings()
  /// A further monitor's window: the computer said that it has no picture for it.
  var refused = false
  let query: [String: Any]
  var paired: Bool { settings.length > 0 }
  /// Paired before per-viewer ids: it can never take a session from
  /// another device, so a busy host means pairing again.
  var legacy: Bool { live_legacy(&settings) > 0 }

  static func key(_ account: String) -> [String: Any] {
    #if os(macOS) && VIEWER
    let service = "Laminar.Viewer.1" // Never enumerate the Mac host’s credentials.
    #else
    let service = "Laminar.1"
    #endif
    return [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service, kSecAttrAccount as String: account,
    ]
  }
  static func forget(_ account: String) -> Bool {
    let result = SecItemDelete(key(account) as CFDictionary)
    return result == errSecSuccess || result == errSecItemNotFound
  }
  /// Keeps a pairing that a paired device brought, in place of an older one.
  static func store(_ account: String, _ data: Data) -> Bool {
    store(key(account), data)
  }
  private static func store(_ query: [String: Any], _ data: Data) -> Bool {
    let rc = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
    guard rc == errSecItemNotFound else { return rc == errSecSuccess }
    var item = query
    item[kSecValueData as String] = data
    item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
    return SecItemAdd(item as CFDictionary, nil) == errSecSuccess
  }
  #if os(macOS)
  private static let quiet = NSLock()
  #endif
  /// Never raises a question. On a Mac a pairing that a differently signed
  /// Laminar saved is one that macOS gives only for the keychain's password.
  static func secret(_ account: String) -> Data? {
    withoutQuestions {
      var query = key(account)
      query[kSecReturnData as String] = true
      var value: CFTypeRef?
      guard SecItemCopyMatching(query as CFDictionary, &value) == errSecSuccess else { return nil }
      return value as? Data
    }
  }
  static func withoutQuestions<T>(_ body: () -> T) -> T {
    #if os(macOS)
    // kSecUseAuthenticationUI and an LAContext don't stop this question (tried on macOS 27.3).
    // The switch below counts for the whole program, so one read at a time.
    quiet.lock()
    defer { quiet.unlock() }
    var ask: DarwinBoolean = true
    SecKeychainGetUserInteractionAllowed(&ask)
    SecKeychainSetUserInteractionAllowed(false)
    defer { SecKeychainSetUserInteractionAllowed(ask.boolValue) }
    #endif
    return body()
  }
  static func saved(_ account: String) -> Settings? { secret(account).flatMap { credentials($0) } }
  static func credentials(_ data: Data) -> Settings? {
    guard !data.isEmpty, data.count <= 8192 else { return nil }
    var settings = Settings()
    settings.length = data.count
    withUnsafeMutablePointer(to: &settings) {
      data.copyBytes(to: live_credentials($0), count: data.count)
    }
    return settings
  }
  static func savedID(_ data: Data) -> String? {
    guard var settings = credentials(data) else { return nil }
    let handle = live_new(0)!
    defer { live_free(handle) }
    var bytes = [CChar](repeating: 0, count: 33)
    guard live_discovery_id(handle, &settings, &bytes) > 0 else { return nil }
    return String(cString: bytes)
  }
  /// `keep`: never forgets the saved pairing, even with --forget (a fresh
  /// dial's second session beside the running one).
  init(host: Bool, account: String, keep: Bool = false) {
    handle = live_new(host ? 1 : 0)!
    query = Self.key(account)
    #if FIXTURE
      defer { settings.relay = CommandLine.arguments.contains("--relay-test") ? 1 : 0 }
    #endif
    if !keep && CommandLine.arguments.contains("--forget") { SecItemDelete(query as CFDictionary) }
    var read = query
    read[kSecReturnData as String] = true
    var value: CFTypeRef?
    let result = SecItemCopyMatching(read as CFDictionary, &value)
    if result == errSecItemNotFound { return }
    guard result == 0, let data = value as? Data, let restored = Self.credentials(data) else {
      fatalError("Keychain read failed (\(result))")
    }
    settings = restored
  }
  deinit { live_free(handle) }

  var discoveryID: String? {
    var bytes = [CChar](repeating: 0, count: 33)
    guard live_discovery_id(handle, &settings, &bytes) > 0 else { return nil }
    return String(cString: bytes)
  }
  var path: String { String(cString: live_path(handle)) }
  #if VIEWER
  static let savedPairing = Notification.Name("Laminar.savedPairing")
  private var loginPairing: Data?
  func checkLogin() {
    guard live_login_verified(handle, &settings),
      let account = query[kSecAttrAccount as String] as? String,
      let before = loginPairing, Self.secret(account) == before else { return }
    loginPairing = nil
    saveCredentials(update: true, required: false)
    NotificationCenter.default.post(name: Self.savedPairing, object: nil)
  }
  #endif
  func connect(_ address: String, code: String, stun: String, rendezvous: String = "") -> Bool {
    // A typed code pairs anew, even where a pairing is saved (the computer
    // forgot this device): the saved one stays until the new one succeeds.
    let existing = paired
    let previous = settings
    if !code.isEmpty && existing { settings.length = 0 }
    guard live_open(handle, address, code, stun, rendezvous, &settings) > 0 else {
      settings = previous
      return false
    }
    #if FIXTURE
      if argument("--trial-pipe") != nil { return true }
    #endif
    #if VIEWER
    loginPairing = credentials
    #endif
    if live_new_pairing(handle) {
      // Paired before: only its key for the login window is new.
      saveCredentials(update: existing, required: !existing || !code.isEmpty)
      #if VIEWER
      // The computer's page can stay open behind another window.
      NotificationCenter.default.post(name: Self.savedPairing, object: nil)
      #endif
    }
    return true
  }
  private var credentials: Data { Self.data(settings) }
  private static func data(_ settings: Settings) -> Data {
    var settings = settings
    let n = settings.length
    return withUnsafeMutablePointer(to: &settings) { Data(bytes: live_credentials($0), count: n) }
  }
  #if os(macOS) && !VIEWER
  /// Host: the saved list as it is now, in a copy of the settings, or empty if there is
  /// none. nil: it can't be read at the moment, and then nobody may write over it.
  func onFile(tries: Int = 5) -> Settings? { onFile(settings, tries: tries) }
  /// From any thread. `base`: the rest of the settings.
  func onFile(_ base: Settings, tries: Int = 5) -> Settings? {
    var read = query
    read[kSecReturnData as String] = true
    for left in (0..<tries).reversed() {
      var value: CFTypeRef?
      let result = Self.withoutQuestions { SecItemCopyMatching(read as CFDictionary, &value) }
      var now = base
      now.length = 0
      if result == errSecItemNotFound { return now }
      if result == errSecSuccess, let data = value as? Data, !data.isEmpty, data.count <= 8192 {
        now.length = data.count
        withUnsafeMutablePointer(to: &now) { data.copyBytes(to: live_credentials($0), count: data.count) }
        return now
      }
      if left > 0 { usleep(100_000) }
    }
    if tries > 1 { note("Pairings unreadable, nothing saved") }
    return nil
  }
  /// Changes the saved list as it is now, not this program's older copy, while no
  /// other Laminar does. False: `body` said no, or it can't be read, locked or saved.
  /// Only on the main thread, which has the settings, and only between sessions: it waits.
  func change(_ body: (inout Settings) -> Bool) -> Bool {
    guard let now = changed(settings, body) else { return false }
    settings = now.list
    taken = now.number
    return true
  }
  /// The same on any other thread, as during a session. nil: nothing is changed. `take` puts
  /// the new list into the settings, on the main thread.
  func changed(_ base: Settings, _ body: (inout Settings) -> Bool) -> Changed? {
    var done: Changed?
    let saved = ListChange.run(lock: NSTemporaryDirectory() + "laminar-pairings.lock", read: { onFile(base) }, edit: body,
      write: {
        guard Self.store(query, Self.data($0)) else { return false }
        // Counted with the lock held, so in the order of the saves.
        done = Changed(list: $0, number: Self.saves.withLock { $0 += 1; return $0 })
        return true
      }
    ) {
      note("The list of paired devices has no lock, so it stays as it is:", $0)
    }
    return saved ? done : nil
  }
  struct Changed { let list: Settings, number: Int }
  private static let saves = OSAllocatedUnfairLock(initialState: 0)
  /// The number of the save whose list the settings have.
  private var taken = 0
  /// Only the list, and never an older one than there is.
  func take(_ new: Changed) {
    guard new.number > taken else { return }
    taken = new.number
    var list = new.list
    settings.length = list.length
    withUnsafeMutablePointer(to: &settings) { to in
      withUnsafeMutablePointer(to: &list) { from in
        UnsafeMutableRawPointer(live_credentials(to)).copyMemory(from: live_credentials(from), byteCount: from.pointee.length)
      }
    }
  }
  #endif
  /// Saves these pairings and goes on with them, or changes nothing.
  func keep(_ changed: Settings) -> Bool {
    let before = settings
    settings = changed
    if Self.store(query, credentials) { return true }
    settings = before
    return false
  }
  /// Without `required` a refusal costs nothing: the next connect tries again.
  func saveCredentials(update: Bool, required: Bool = true) {
    let data = credentials
    let rc: OSStatus
    if update {
      rc = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
    } else {
      var item = query
      item[kSecValueData as String] = data
      item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
      rc = SecItemAdd(item as CFDictionary, nil)
    }
    guard rc == 0 else {
      if required { fatalError("Keychain save failed (\(rc))") }
      return NSLog("The key for signing in remotely wasn't saved (%d)", rc)
    }
  }
}

#if os(macOS)
/// The permission to type, click and move windows. Apple has renamed it twice.
/// Its old name now belongs to a page only for screen readers and the like.
enum ControlAccess {
  static let title = name(ProcessInfo.processInfo.operatingSystemVersion)
  /// The link kept its name: on 27.3 it still opens this permission's page.
  static let page = "Privacy_Accessibility"
  /// From 27.3 macOS asks which apps may be controlled. A desktop needs all.
  static let asksWhichApps = asks(ProcessInfo.processInfo.operatingSystemVersion)

  static func name(_ v: OperatingSystemVersion) -> String {
    if asks(v) { return T("System & App Protection Override") }
    return v.majorVersion < 27 ? T("Accessibility") : T("Device Control and Data Access")
  }
  static func asks(_ v: OperatingSystemVersion) -> Bool { (v.majorVersion, v.minorVersion) >= (27, 3) }

  /// Allowed for every app. AXIsProcessTrusted is also true for just one.
  static var whole: Bool {
    if #available(macOS 27.3, *) { return check(prompt: false) }
    return AXIsProcessTrusted()
  }
  /// Allowed, but only for apps the person chose. Seldom: macOS keeps such an
  /// entry as it is, so it has to be removed before the app can be added again.
  static var limited: Bool { asksWhichApps && AXIsProcessTrusted() && !whole }
  /// Lets macOS ask the person at this Mac. The answer comes later.
  @discardableResult static func request() -> Bool { check(prompt: true) }

  private static func check(prompt: Bool) -> Bool {
    var options: [CFString: Any] = [kAXTrustedCheckOptionPrompt.takeUnretainedValue(): prompt]
    if #available(macOS 27.3, *) {
      options[kAXTrustedCheckOptionTargetBundleIdentifier] = kAXTrustedCheckTargetAllApplications
    }
    return AXIsProcessTrustedWithOptions(options as CFDictionary)
  }
}
#endif
