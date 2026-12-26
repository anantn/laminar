#if os(macOS) && UPDATES
import AppKit
import Combine
import Sparkle

/// New versions, by Sparkle: once it may look for them (it asks at the second start, and Settings
/// has the switch), it reads the list of our releases once a day, asks before it installs one, and
/// takes only one signed with our key, whichever team signed the app. Only what release.sh builds has this.
@MainActor final class Updates: NSObject, ObservableObject, SPUUpdaterDelegate {
  static let shared = Updates()
  private var sparkle: SPUStandardUpdaterController!
  /// The version that waits until no session is open.
  @Published private(set) var waiting: String?
  private var install: (() -> Void)?
  private var timer: Timer?
  private weak var sessions: Sessions?
  private var quiet = 0
  private var said: NSAlert?

  func start(_ sessions: Sessions) {
    guard sparkle == nil else { return }
    self.sessions = sessions
    sparkle = SPUStandardUpdaterController(startingUpdater: true, updaterDelegate: self, userDriverDelegate: nil)
    timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in MainActor.assumeIsolated { self.tick() } }
  }
  var automatic: Bool {
    get { sparkle?.updater.automaticallyChecksForUpdates ?? false }
    set { objectWillChange.send(); sparkle?.updater.automaticallyChecksForUpdates = newValue }
  }
  func look() { if waiting != nil { say() } else { sparkle?.checkForUpdates(nil) } }

  /// The new version only replaces this app. A session in its window would end with it.
  func updater(_ updater: SPUUpdater, shouldPostponeRelaunchForUpdate item: SUAppcastItem, untilInvokingBlock go: @escaping () -> Void) -> Bool {
    guard sessions?.front != nil else { return false }
    (install, waiting) = (go, item.displayVersionString)
    // Its window would go on offering Install and Relaunch, as if the click was lost.
    DispatchQueue.main.async { self.say() }
    return true
  }
  /// In place of Sparkle's window, over the session, until OK or the update begins.
  private func say() {
    sparkle.userDriver.dismissUpdateInstallation()
    guard let waiting, said == nil, let window = sessions?.frontWindow ?? NSApp.mainWindow else { return }
    let alert = NSAlert()
    alert.messageText = T("Version \(waiting) is installed as soon as no session is open.")
    alert.addButton(withTitle: T("OK"))
    said = alert
    alert.beginSheetModal(for: window) { _ in self.said = nil }
  }
  private func tick() {
    if sessions?.front == nil, let install {
      (self.install, waiting) = (nil, nil)
      if let sheet = said?.window { sheet.sheetParent?.endSheet(sheet) }
      install()
    }
    // The part that shares comes with the app, but runs from its own place until nobody has used
    // this Mac for a minute: a device whose network is gone for a moment comes back to it.
    let share = ShareModel.shared
    quiet = share.sharing && share.status?.viewer == nil ? quiet + 1 : 0
    if quiet == 60 { share.renew() }
  }
}
#endif
