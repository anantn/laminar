import Foundation

/// Makes "Laminar Mic" the default input while a viewer has its microphone
/// switched on, since many apps record from the default and offer no choice,
/// and puts the person's own back afterwards.
///
/// A process of its own does both, as for the speakers, so a host that is
/// killed puts it back too. The file is for when that process dies as well, or
/// the power goes: macOS keeps the default, so the next host puts it back.
enum DefaultInput {
  static let argument = "--input-guard"
  static let ours = "in.kix.laminar.mic.input"
  private static var saved: URL {
    FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("Laminar/input-before")
  }

  static func guardInput(_ input: InputChoice = SystemInput(), file: URL = saved) {
    Guard.wait { take(input, file) }
  }
  /// Returns how to put it back. Nothing to do when it already is ours.
  static func take(_ input: InputChoice, _ file: URL) -> () -> Void {
    let before = input.current()
    guard before != ours, input.present(ours) else { return {} }
    // Held open and locked for as long as the change lasts.
    let held: FileHandle
    do {
      try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
      let fd = open(file.path, O_RDWR | O_CREAT | O_EXLOCK | O_NONBLOCK | O_CLOEXEC, 0o600)
      guard fd >= 0 else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
      held = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
      try held.truncate(atOffset: 0)
      try held.write(contentsOf: Data((before ?? "").utf8))
      try held.synchronize()
    } catch {
      NSLog("Default input unchanged, the old one can't be saved: %@", String(describing: error))
      return {}
    }
    guard input.choose(ours) else {
      try? FileManager.default.removeItem(at: file)
      NSLog("Default input: macOS refused the change")
      return {}
    }
    NSLog("Default input: Laminar Mic instead of %@", before ?? "none")
    return {
      try? held.close()
      putBack(input, file)
    }
  }
  /// After a session, and at the host's start for one that ended badly.
  static func putBack(_ input: InputChoice = SystemInput(), _ file: URL = saved) {
    // Locked: a session of another host uses it now.
    let fd = open(file.path, O_RDONLY | O_EXLOCK | O_NONBLOCK | O_CLOEXEC)
    guard fd >= 0 else { return }
    let held = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    var done = true
    defer {
      if done { try? FileManager.default.removeItem(at: file) }
      try? held.close()
    }
    let before = String(decoding: (try? held.readToEnd()) ?? Data(), as: UTF8.self)
    // Another choice made meanwhile stays. A device that is gone can't return.
    guard input.current() == ours, !before.isEmpty, input.present(before) else { return }
    // CoreAudio applies it a moment later.
    for _ in 0..<4 {
      let chosen = input.choose(before)
      usleep(50_000)
      if chosen && input.current() == before { NSLog("Default input: back to %@", before); return }
    }
    done = false  // the next host tries again
    NSLog("Default input: couldn't go back to %@", before)
  }
}

/// Follows the viewer's switch from the session's loop without holding it up.
final class InputSwitch: @unchecked Sendable {
  private static let queue = DispatchQueue(label: "default input")
  private var on = false
  private var back: (() -> Void)?  // on the queue
  func follow(_ wanted: Bool) {
    guard wanted != on else { return }
    on = wanted
    Self.queue.async { self.set(wanted) }
  }
  private func set(_ on: Bool) {
    if on {
      if back == nil { back = Guard.start(DefaultInput.argument, "Default input") }
    } else {
      back?()
      back = nil
    }
  }
  /// The session is over. Waits, so the next one finds the person's own input.
  func end() {
    on = false
    Self.queue.sync { set(false) }
  }
}
