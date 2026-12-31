import Foundation

/// A change of the list of paired devices, which another Laminar may change as well.
enum ListChange {
  /// Without the lock nothing is written: the change could undo one that another Laminar has
  /// just saved, or be undone, and yet both would seem done. `edit` sees the list all the same,
  /// since reading needs no lock, so a device that is paired already still gets in.
  static func run<List>(lock path: String, read: () -> List?, edit: (inout List) -> Bool, write: (List) -> Bool,
                        told: (Int32) -> Void) -> Bool {
    let lock = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0o600)
    defer { if lock >= 0 { close(lock) } }
    var held = lock >= 0
    while held, flock(lock, LOCK_EX) != 0 { held = errno == EINTR }
    if !held { told(errno) }
    guard var now = read(), edit(&now), held else { return false }
    return write(now)
  }
}
