#if os(macOS) || (os(iOS) && !targetEnvironment(simulator))
import Network
import QuartzCore
#if os(macOS)
import CryptoKit

// The prefix finds every monitor, including ones no longer attached.
enum FrameRows {
  private static func hash(_ key: String) -> String {
    SHA256.hash(data: Data(key.utf8)).prefix(16).map { String(format: "%02x", $0) }.joined()
  }
  static func folder(_ id: String, _ monitor: String, root: URL = viewerDirectory) -> URL {
    root.appendingPathComponent("rows").appendingPathComponent(hash(id) + hash(monitor))
  }
  static func remove(_ id: String, root: URL = viewerDirectory) {
    let rows = root.appendingPathComponent("rows"), prefix = hash(id)
    let files = FileManager.default
    guard (try? rows.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) == false,
          let folders = try? files.contentsOfDirectory(at: rows, includingPropertiesForKeys: [.isSymbolicLinkKey]) else { return }
    for folder in folders {
      let name = folder.lastPathComponent
      guard name.hasPrefix(prefix), name.count == 64, name.allSatisfy(\.isHexDigit),
            (try? folder.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) == false else { continue }
      for file in ["frames.csv", ".frame-ranges.json"] { unlink(folder.appendingPathComponent(file).path) }
      rmdir(folder.path)
    }
  }
}
#endif

// The host's receipt channel never sees these paths. Sample on the session
// worker, including intervals with no new pictures.
final class Flight: @unchecked Sendable {
  let directory: URL
  let monitor = NWPathMonitor()
  let frames: FileHandle
  #if os(macOS)
  var outbox = FileHandle.nullDevice
  #endif
  private(set) var network: FileHandle
  // "Keep session logs" was on when the session started.
  let logs = live_logs(-1) == 1
  let start = CACurrentMediaTime()
  var previous = 0.0, bytes: UInt64 = 0
  // How late a 100 ms main-queue timer fires: the worst since the last
  // network row. Busy main thread if high; touches late from the system if
  // touchLate is high while this stays low.
  let beat = DispatchSource.makeTimerSource(queue: .main)
  let lateLock = NSLock()
  var late = 0.0
  // Worst touch delay since the last network row: time only, no position.
  var touchLate = 0.0
  // What the fingers do and how far the picture is zoomed, set on the main
  // thread and written with each network row.
  private let viewLock = NSLock()
  private var zoom: Float = 1
  private var fingers = {
    #if os(iOS)
    UserDefaults.standard.object(forKey: "input.touch") as? Bool ?? true ? "touch" : "pointer"
    #else
    "mouse"
    #endif
  }()
  func view(zoom: Float, touch: Bool) {
    viewLock.withLock { self.zoom = zoom; fingers = touch ? "touch" : "pointer" }
  }
  init(_ worker: DispatchQueue, root: URL = viewerDirectory) {
    directory = root.appendingPathComponent(UUID().uuidString)
    var folder = directory
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? folder.setResourceValues(values)
    let logs = logs
    func create(_ name: String) -> FileHandle {
      guard logs else { return .nullDevice }
      let url = folder.appendingPathComponent(name)
      FileManager.default.createFile(atPath: url.path, contents: nil)
      return (try? FileHandle(forWritingTo: url)) ?? .nullDevice
    }
    // The core's log pruning knows this folder by these files (FLIGHT in
    // core/live/src/logs.rs): keep that list in step when changing them.
    frames = create("frames.csv")
    network = create("network.csv")
    let drawing = DrawTrial.next()
    if logs { try? Data("\(drawing)\n".utf8).write(to: folder.appendingPathComponent("drawing.txt")) }
    // Which build made this session, readable off the device by any thread.
    let build = Bundle.main.object(forInfoDictionaryKey: "LaminarBuild") as? String ?? "unknown"
    if logs { try? Data("build=\(build)\n".utf8).write(to: folder.appendingPathComponent("build.txt")) }
    try? network.write(contentsOf: Data("elapsed_ms,rtt_ns,rx_bps,loss_bp,path,interface,status,main_late_ms,touch_late_ms,zoom,fingers\n".utf8))
    monitor.start(queue: worker)
    var due = CACurrentMediaTime() + 0.1
    beat.schedule(deadline: .now() + 0.1, repeating: 0.1, leeway: .milliseconds(1))
    beat.setEventHandler { [weak self] in
      let now = CACurrentMediaTime()
      let late = max(0, now - due)
      due = late > 0.1 ? now + 0.1 : due + 0.1
      guard let self else { return }
      lateLock.withLock { self.late = max(self.late, late) }
    }
    beat.resume()
  }
  deinit {
    beat.cancel()
    monitor.cancel()
    #if os(macOS)
    try? FileManager.default.removeItem(at: directory)
    #endif
  }
  /// The main thread handles a touch sample that UIKit stamped at `time`.
  func touched(_ time: Double) {
    let wait = CACurrentMediaTime() - time
    lateLock.withLock { touchLate = max(touchLate, wait) }
  }
  /// The network rows keep a rolling 24 hours, as the core's one row a
  /// second does (seconds.rs KEEP): checked once an hour.
  static let keepSeconds = 24.0 * 3600
  private var trimmed = 0.0
  private func trim(before: Double) {
    let url = directory.appendingPathComponent("network.csv")
    guard logs, let text = try? String(contentsOf: url, encoding: .utf8) else { return }
    var lines = text.split(separator: "\n", omittingEmptySubsequences: true)
    guard let header = lines.first else { return }
    lines = lines.dropFirst().filter { line in
      Double(line.prefix { $0 != "," }).map { $0 / 1000 >= before } ?? false
    }
    try? network.close()
    try? Data(([header] + lines).joined(separator: "\n").appending("\n").utf8).write(to: url, options: .atomic)
    network = (try? FileHandle(forWritingTo: url)) ?? .nullDevice
    _ = try? network.seekToEnd()
  }
  func sample(_ s: Sample, _ path: String) {
    let elapsed = CACurrentMediaTime() - start
    guard elapsed - previous >= 0.25 else { return }
    let p = monitor.currentPath
    // The kind of link only, never an interface's name.
    let kinds: [(NWInterface.InterfaceType, String)] = [(.wifi, "wifi"), (.cellular, "cellular"), (.wiredEthernet, "wired")]
    let names = kinds.filter { p.usesInterfaceType($0.0) }.map(\.1).joined(separator: "+")
    let bps = Int(Double(s.bytes - min(bytes, s.bytes)) * 8 / (elapsed - previous))
    let (worst, touch) = lateLock.withLock { () -> (Double, Double) in
      defer { late = 0; touchLate = 0 }
      return (late, touchLate)
    }
    let (zoom, fingers) = viewLock.withLock { (zoom, fingers) }
    let row = "\(Int(elapsed * 1000)),\(s.rtt),\(bps),\(s.loss),\"\(path)\",\(names),\(p.status),"
      + String(format: "%.1f,%.1f,%.2f,%@\n", worst * 1000, touch * 1000, zoom, fingers)
    try? network.write(contentsOf: Data(row.utf8))
    if elapsed - trimmed >= 3600 {
      trimmed = elapsed
      if elapsed > Self.keepSeconds { trim(before: elapsed - Self.keepSeconds) }
    }
    previous = elapsed
    bytes = s.bytes
  }
}
#endif
