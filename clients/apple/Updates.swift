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
  private weak var link: Link?
  private var quiet = 0

  func start(_ link: Link) {
    guard sparkle == nil else { return }
    self.link = link
    sparkle = SPUStandardUpdaterController(startingUpdater: true, updaterDelegate: self, userDriverDelegate: nil)
    timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in MainActor.assumeIsolated { self.tick() } }
  }
  var automatic: Bool {
    get { sparkle?.updater.automaticallyChecksForUpdates ?? false }
    set { objectWillChange.send(); sparkle?.updater.automaticallyChecksForUpdates = newValue }
  }
  func look() { sparkle?.checkForUpdates(nil) }

  /// The new version only replaces this app. A session in its window would end with it.
  func updater(_ updater: SPUUpdater, shouldPostponeRelaunchForUpdate item: SUAppcastItem, untilInvokingBlock go: @escaping () -> Void) -> Bool {
    guard link?.active == true else { return false }
    (install, waiting) = (go, item.displayVersionString)
    return true
  }
  private func tick() {
    if link?.active != true, let install {
      (self.install, waiting) = (nil, nil)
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
