import AppKit
import os

/// macOS notes on every event which process posted it. Some programs only take
/// letters from a real keyboard, and refuse one that has a process. During a
/// session its keys pass without that note. Keys of other processes and all
/// clicks stay as they are. Every key on this Mac waits for the filter, so it has
/// a thread of its own that a busy main thread can't hold up. In a password field
/// macOS lets no filter see the keys: they arrive with the note, as they did before.
final class KeyFilter: @unchecked Sendable {
  /// OpenEmu reads a real keyboard by itself and takes events only from programs:
  /// without the note a game there would get no key at all.
  static let noted: Set<String> = ["org.openemu.OpenEmu"]
  private var port: CFMachPort?
  private var observer: NSObjectProtocol?
  private let on = OSAllocatedUnfairLock(initialState: true)

  static func plain(_ event: CGEvent, from pid: pid_t) {
    if event.getIntegerValueField(.eventSourceUnixProcessID) == Int64(pid) {
      event.setIntegerValueField(.eventSourceUnixProcessID, value: 0)
    }
  }

  private func front(_ program: String?) {
    let plain = program.map { !Self.noted.contains($0) } ?? true
    on.withLock { $0 = plain }
  }

  static func start() -> (() -> Void)? {
    let filter = KeyFilter()
    let types: [CGEventType] = [.keyDown, .keyUp, .flagsChanged]
    guard let port = CGEvent.tapCreate(
      tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap,
      eventsOfInterest: types.reduce(0) { $0 | 1 << CGEventMask($1.rawValue) },
      callback: { _, type, event, info in
        let filter = Unmanaged<KeyFilter>.fromOpaque(info!).takeUnretainedValue()
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
          if let port = filter.port, CFMachPortIsValid(port) { CGEvent.tapEnable(tap: port, enable: true) }
        } else if filter.on.withLock({ $0 }) {
          KeyFilter.plain(event, from: getpid())
        }
        return Unmanaged.passUnretained(event)
      }, userInfo: Unmanaged.passUnretained(filter).toOpaque())
    else { return nil }
    filter.port = port
    let center = NSWorkspace.shared.notificationCenter
    filter.observer = center.addObserver(
      forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: nil
    ) { [weak filter] note in
      filter?.front((note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication)?.bundleIdentifier)
    }
    filter.front(NSWorkspace.shared.frontmostApplication?.bundleIdentifier)
    let source = CFMachPortCreateRunLoopSource(nil, port, 0)
    // The thread keeps the filter alive, and ends when its port does.
    let thread = Thread {
      CFRunLoopAddSource(CFRunLoopGetCurrent(), source, .commonModes)
      withExtendedLifetime(filter) { CFRunLoopRun() }
    }
    thread.name = "keys"
    thread.qualityOfService = .userInteractive
    thread.start()
    // The last keys went up just before this and are still on their way, so the
    // filter goes on for a moment. A key that is in it when its port goes is lost:
    // 2 of 10 were, and stayed down. So then it only lets everything pass, and
    // the port goes last. Nobody waits for that, and a next session's own filter
    // may run beside it.
    return {
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
        filter.observer.map(center.removeObserver)
        filter.on.withLock { $0 = false }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { CFMachPortInvalidate(port) }
      }
    }
  }
}
