// No audio hardware. Run the real pipe lifecycle with an in-memory device.
import CoreAudio
import Foundation

private let master = SpeakerControl(selector: kAudioDevicePropertyMute,
  scope: kAudioObjectPropertyScopeOutput, channel: 0)

private final class Output: SpeakerOutput {
  let device: AudioDeviceID = 42
  let channels = 2
  var values = [master: UInt32(0)]
  var failOnce: SpeakerControl?
  var trace = false

  func writableValue(_ key: SpeakerControl) -> UInt32? { values[key] }
  func set(_ key: SpeakerControl, _ value: UInt32) -> OSStatus {
    precondition(values[key] != nil)
    if key == failOnce { failOnce = nil; return -1 }
    if trace { FileHandle.standardError.write(Data("write=\(value)\n".utf8)) }
    values[key] = value
    return noErr
  }
}

private final class Input: InputChoice {
  var now: String?, devices: Set<String>, refuses = false, wrote: () -> Void = {}
  init(_ now: String?, _ devices: Set<String>) { (self.now, self.devices) = (now, devices) }
  func current() -> String? { now }
  func present(_ uid: String) -> Bool { devices.contains(uid) }
  func choose(_ uid: String) -> Bool {
    if refuses { return false }
    now = uid
    wrote()
    return true
  }
}

@main struct SpeakerTests {
  // The default input: ours for the session, then the person's own again.
  static func input() throws {
    let ours = DefaultInput.ours, all: Set = [ours, "own", "other"]
    let file = FileManager.default.temporaryDirectory.appendingPathComponent("laminar-input-\(getpid())/before")
    defer { try? FileManager.default.removeItem(at: file.deletingLastPathComponent()) }
    func kept() -> Bool { FileManager.default.fileExists(atPath: file.path) }
    func session(_ i: Input, _ during: () -> Void = {}) -> String? {
      let back = DefaultInput.take(i, file)
      during()
      back()
      precondition(!kept())
      return i.now
    }
    var i = Input("own", all)
    i.wrote = { precondition(kept()) }  // saved before the change
    precondition(session(i) { precondition(i.now == ours) } == "own")
    // Another one chosen meanwhile stays, and ours too if it was the person's.
    precondition(session(i) { i.now = "other" } == "other")
    i = Input(ours, all)
    precondition(session(i) == ours)
    // Gone meanwhile, never there, or without the driver: left to macOS.
    i = Input("own", all)
    precondition(session(i) { i.devices.remove("own") } == ours)
    precondition(session(Input(nil, all)) == ours)
    precondition(session(Input("own", ["own"])) == "own")
    i.refuses = true; i.now = "own"
    precondition(session(i) == "own")
    // Everything died during a session: the next host puts it back, once.
    i = Input("own", all)
    var died: (() -> Void)? = DefaultInput.take(i, file)
    DefaultInput.putBack(i, file)  // not while that session lives
    precondition(kept() && i.now == ours && died != nil)
    died = nil
    i.refuses = true
    DefaultInput.putBack(i, file)
    precondition(kept() && i.now == ours)
    i.refuses = false
    DefaultInput.putBack(i, file)
    precondition(!kept() && i.now == "own")
    i.now = ours
    DefaultInput.putBack(i, file)
    precondition(i.now == ours)
    print("The default input goes back")
  }
  static func exerciseExit(_ number: Int32) throws {
    let session = Process()
    session.executableURL = Bundle.main.executableURL
    session.arguments = [String(number)]
    let log = Pipe()
    session.standardError = log
    try session.run()
    // The guard inherits stderr. EOF means both it and its parent exited.
    let bytes = log.fileHandleForReading.readDataToEndOfFile()
    session.waitUntilExit()
    precondition(session.terminationStatus == number)
    let writes = String(decoding: bytes, as: UTF8.self).split(separator: "\n").filter { $0.hasPrefix("write=") }
    precondition(writes == ["write=1", "write=0"])
    print("Restored after", number)
  }

  // A program started during the session inherits whatever isn't
  // close-on-exec, as the session hook did. Ending the session must still
  // take well under a second, not as long as that program runs.
  static func exerciseInherited() throws {
    let session = Process()
    session.executableURL = Bundle.main.executableURL
    session.arguments = ["inherit"]
    try session.run()
    session.waitUntilExit()
    precondition(session.terminationStatus == 0)
  }

  static func main() throws {
    let output = Output()
    if CommandLine.arguments.last == Speakers.argument {
      output.trace = true
      Speakers.guardOutput(output)
      return
    }
    if CommandLine.arguments.last == "inherit" {
      let restore = Speakers.start(keepPlaying: false)!
      var pid: pid_t = 0
      let argv: [UnsafeMutablePointer<CChar>?] = [strdup("/bin/sleep"), strdup("5"), nil]
      precondition(posix_spawn(&pid, "/bin/sleep", nil, nil, argv, environ) == 0)
      let start = Date()
      restore()
      let took = Date().timeIntervalSince(start)
      kill(pid, SIGKILL)
      precondition(took < 0.5, "restore waited \(took) s for an unrelated program")
      print("Restored in", Int(took * 1000), "ms with another program running")
      return
    }
    if CommandLine.arguments.count == 2 {
      let restore = Speakers.start(keepPlaying: false)!
      let number = Int32(CommandLine.arguments[1])!
      if number == 0 { restore(); return }
      signal(number, SIG_DFL)
      kill(getpid(), number)
      exit(3)
    }
    precondition(Speakers.start(keepPlaying: true) == nil)
    let global = SpeakerControl(selector: kAudioDevicePropertyMute, scope: kAudioObjectPropertyScopeGlobal, channel: 0)
    let left = SpeakerControl(selector: kAudioDevicePropertyVolumeScalar, scope: kAudioObjectPropertyScopeOutput, channel: 1)
    let right = SpeakerControl(selector: left.selector, scope: left.scope, channel: 2)
    output.values = [master: 0, global: 1, left: Float(0.35).bitPattern]
    let original = output.values
    let restore = Speakers.mute(output)
    precondition(output.values == [master: 1, global: 1, left: original[left]!])
    output.values[global] = 0
    output.failOnce = master
    restore()
    precondition(output.values == original)
    let volumes = [left: Float(0.19).bitPattern, right: Float(0.735).bitPattern]
    output.values = volumes
    let unmute = Speakers.mute(output)
    precondition(output.values == [left: 0, right: 0])
    unmute()
    precondition(output.values == volumes)
    output.values[master] = 0
    output.failOnce = master
    let fallback = Speakers.mute(output)
    precondition(output.values == [left: 0, right: 0, master: 0])
    fallback()
    precondition(output.values == volumes.merging([master: 0]) { a, _ in a })
    try input()
    for number in [0, SIGINT, SIGTERM, SIGHUP, SIGKILL] { try exerciseExit(number) }
    try exerciseInherited()
    print("Speaker tests passed without accessing audio hardware")
  }
}
