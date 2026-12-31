// Two programs change the list of paired devices at the same time. What either reports as
// saved is there afterwards, also when the lock can't be taken. No Keychain: a list in memory.
import Foundation

private final class Saved: @unchecked Sendable {
  private let guarding = NSLock()
  private var list = ""
  var now: String { get { guarding.withLock { list } } set { guarding.withLock { list = newValue } } }
}

@main struct ListChangeTests {
  static func main() {
    let folder = NSTemporaryDirectory() + "laminar-list-\(getpid())"
    try! FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(atPath: folder) }
    for (path, works) in [(folder + "/lock", true), (folder, false), (folder + "/none/lock", false)] {
      let saved = Saved()
      let add = { @Sendable (device: String, meanwhile: () -> Void) -> Bool in
        ListChange.run(lock: path, read: { saved.now }, edit: { meanwhile(); $0 += device; return true },
                       write: { saved.now = $0; return true }, told: { _ in })
      }
      let done = DispatchSemaphore(value: 0)
      let other = Saved()
      let one = add("b") {
        Thread.detachNewThread {
          if add("c", {}) { other.now = "saved" }
          done.signal()
        }
        if done.wait(timeout: .now() + 0.5) == .success { done.signal() } // else it waits for the lock
      }
      done.wait()
      print("lock \(works ? "works" : "can't be taken"): b \(one), c \(other.now == "saved"), on file \"\(saved.now)\"")
      precondition(one == saved.now.contains("b") && (other.now == "saved") == saved.now.contains("c"), "a change seemed saved and was lost")
      precondition(!works || saved.now == "bc")
      // What the change would do is still known, so a refusal and a failure can be told apart.
      var asked = false
      _ = ListChange.run(lock: path, read: { "" }, edit: { _ in asked = true; return true }, write: { _ in true }, told: { _ in })
      precondition(asked)
      precondition(!ListChange.run(lock: path, read: { nil as String? }, edit: { _ in true }, write: { _ in true }, told: { _ in }))
    }
    print("PASS list changes")
  }
}
