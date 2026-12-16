import CoreAudio
import Foundation

// Both controls are four bytes. Preserve Float32 volume bits verbatim.
struct SpeakerControl: Hashable, CustomStringConvertible {
  let selector: AudioObjectPropertySelector
  let scope: AudioObjectPropertyScope
  let channel: UInt32

  var description: String {
    let scopeName = scope == kAudioObjectPropertyScopeOutput ? "output" : "global"
    let property = selector == kAudioDevicePropertyMute ? "mute" : "volume"
    return "\(scopeName).\(property)[\(channel)]"
  }

  func describe(_ bits: UInt32) -> String {
    selector == kAudioDevicePropertyMute ? String(bits) : String(Float(bitPattern: bits))
  }

  var address: AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: channel)
  }
}

protocol SpeakerOutput {
  var device: AudioDeviceID { get }
  var channels: Int { get }
  func writableValue(_ control: SpeakerControl) -> UInt32?
  func set(_ control: SpeakerControl, _ value: UInt32) -> OSStatus
}

struct DefaultOutput: SpeakerOutput {
  // The number changes when the audio daemon restarts. The name does not.
  private let uid: CFString
  var device: AudioDeviceID {
    var key = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var name = uid, id = AudioDeviceID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout.size(ofValue: id))
    _ = withUnsafeMutablePointer(to: &name) {
      AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &key,
        UInt32(MemoryLayout<CFString>.size), $0, &size, &id)
    }
    return id
  }
  let channels: Int

  init?() {
    var key = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultOutputDevice,
      mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var id = AudioDeviceID(kAudioObjectUnknown)
    var size = UInt32(MemoryLayout.size(ofValue: id))
    guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &key, 0, nil, &size, &id) == noErr,
          id != kAudioObjectUnknown else { return nil }
    var name: Unmanaged<CFString>?
    key.mSelector = kAudioDevicePropertyDeviceUID
    size = UInt32(MemoryLayout<CFString?>.size)
    guard AudioObjectGetPropertyData(id, &key, 0, nil, &size, &name) == noErr, let name else { return nil }
    uid = name.takeRetainedValue()
    key.mSelector = kAudioDevicePropertyStreamConfiguration
    key.mScope = kAudioObjectPropertyScopeOutput
    guard AudioObjectGetPropertyDataSize(id, &key, 0, nil, &size) == noErr,
          size >= MemoryLayout<UInt32>.size else { channels = 0; return }
    let buffer = UnsafeMutableRawPointer.allocate(byteCount: Int(size), alignment: MemoryLayout<AudioBufferList>.alignment)
    defer { buffer.deallocate() }
    guard AudioObjectGetPropertyData(id, &key, 0, nil, &size, buffer) == noErr else { channels = 0; return }
    let list = UnsafeMutableAudioBufferListPointer(buffer.assumingMemoryBound(to: AudioBufferList.self))
    channels = list.reduce(0) { $0 + Int($1.mNumberChannels) }
  }

  func writableValue(_ control: SpeakerControl) -> UInt32? {
    var key = control.address
    var writable: DarwinBoolean = false
    var value: UInt32 = 0
    var size = UInt32(MemoryLayout.size(ofValue: value))
    guard AudioObjectHasProperty(device, &key),
          AudioObjectIsPropertySettable(device, &key, &writable) == noErr, writable.boolValue,
          AudioObjectGetPropertyData(device, &key, 0, nil, &size, &value) == noErr, size == 4
    else { return nil }
    return value
  }

  func set(_ control: SpeakerControl, _ value: UInt32) -> OSStatus {
    var key = control.address
    var bits = value
    return AudioObjectSetPropertyData(device, &key, 0, nil, 4, &bits)
  }
}

// A change to the Mac's sound that must not outlast the session. It runs in a
// separate process so even an abrupt host exit closes the pipe.
// No CoreAudio calls from signal handlers.
enum Guard {
  /// Starts this program again with `argument`. Returns how to end it, once the
  /// change is made.
  static func start(_ argument: String, _ name: String) -> (() -> Void)? {
    let child = Process()
    let lifetime = Pipe()
    let ready = Pipe()
    child.executableURL = Bundle.main.executableURL
    child.arguments = [argument]
    child.standardInput = lifetime
    child.standardOutput = ready
    // Only the guard may hold these: a program started later (the session
    // hook) that inherited the write end kept the guard, and with it the
    // next session's accept, waiting until that program ended.
    for handle in [lifetime.fileHandleForReading, lifetime.fileHandleForWriting,
                   ready.fileHandleForReading, ready.fileHandleForWriting] {
      _ = fcntl(handle.fileDescriptor, F_SETFD, FD_CLOEXEC)
    }
    do {
      try child.run()
      guard try ready.fileHandleForReading.read(upToCount: 1) == Data([1]) else {
        print(name, "unavailable")
        return nil
      }
    } catch {
      print(name, "guard failed", error)
      return nil
    }
    return {
      try? lifetime.fileHandleForWriting.close()
      // The next session's accept waits here: a second at most. A guard
      // still restoring after that finishes on its own.
      let deadline = Date().addingTimeInterval(1)
      while child.isRunning && Date() < deadline { usleep(5_000) }
      if child.isRunning {
        print(name, "guard still restoring after 1 s; not waiting for it")
      } else if child.terminationStatus != 0 {
        print(name, "guard exited", child.terminationStatus)
      }
    }
  }

  /// In the new process: makes the change, says so, and undoes it when the host
  /// lets go of the pipe or dies.
  static func wait(_ change: () -> (() -> Void)?) {
    // Only the internal child has a pipe for both stdin and stdout.
    var info = stat()
    for fd in [STDIN_FILENO, STDOUT_FILENO] {
      guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFIFO else { return }
    }
    // Group termination should close the parent's pipe and leave us time to restore.
    for number in [SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGPIPE] { signal(number, SIG_IGN) }
    guard let restore = change() else { return }
    defer { restore() }
    do {
      try FileHandle.standardOutput.write(contentsOf: Data([1]))
      _ = try FileHandle.standardInput.read(upToCount: 1)
    } catch { NSLog("Sound guard's pipe: %@", String(describing: error)) }
  }
}

enum Speakers {
  static let argument = "--speaker-guard"

  static func start(keepPlaying: Bool) -> (() -> Void)? {
    guard !keepPlaying else { print("Host speakers unchanged by viewer request"); return nil }
    return Guard.start(argument, "Host speakers")
  }

  static func guardOutput(_ output: SpeakerOutput?) {
    Guard.wait {
      guard let output else { NSLog("Host speakers: no default output"); return nil }
      return mute(output)
    }
  }

  static func mute(_ output: SpeakerOutput) -> () -> Void {
    var saved = [(SpeakerControl, UInt32)]()
    // Some devices expose the same control in both scopes. Snapshot every
    // supported address before the first write. Never touch the input scope.
    let scopes = [kAudioObjectPropertyScopeOutput, kAudioObjectPropertyScopeGlobal]
    func apply(_ selector: AudioObjectPropertySelector, _ target: UInt32) -> Bool {
      let controls = (0...output.channels).flatMap { channel in
        scopes.map { SpeakerControl(selector: selector, scope: $0, channel: UInt32(channel)) }
      }
      let snapshot = controls.compactMap { key in output.writableValue(key).map { (key, $0) } }
      var covered = Set<UInt32>()
      for (key, value) in snapshot {
        if key.channel != 0 && covered.contains(0) { break }
        let status = value == target ? noErr : output.set(key, target)
        if status == noErr {
          saved.append((key, value))
          covered.insert(key.channel)
        } else {
          NSLog("Host speakers: device %u control %@ failed %d", output.device, String(describing: key), status)
        }
      }
      return covered.contains(0) || (output.channels > 0 && covered.count == output.channels)
    }
    let muted = apply(kAudioDevicePropertyMute, 1) || apply(kAudioDevicePropertyVolumeScalar, 0)
    let values = saved.map { "\($0.0)=\($0.0.describe($0.1))" }.joined(separator: ", ")
    NSLog("Host speakers: device %u %@, saved %@", output.device, muted ? "muted" : "mute incomplete", values)
    return {
      for (key, value) in saved.reversed() {
        var status = output.set(key, value)
        // CoreAudio can apply writes asynchronously. Check the original
        // device before the guard exits and retry transient failures.
        var verified = false
        for attempt in 0...3 {
          if attempt > 0 {
            usleep(50_000)
            if status != noErr { status = output.set(key, value) }
          }
          if status == noErr && output.writableValue(key) == value { verified = true; break }
        }
        NSLog("Host speakers: device %u %@ %@=%@ status %d", output.device,
              verified ? "restored" : "restore unverified", key.description, key.describe(value), status)
      }
    }
  }
}
