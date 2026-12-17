import AppKit

@main struct KeyFilterTests {
  // Only our own keys lose the sender's note.
  static func main() {
    let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)!
    var letter: UniChar = 0xe9
    event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &letter)
    event.flags = .maskShift
    for (sender, left) in [(Int64(getpid()), Int64(0)), (Int64(getpid()) + 1, Int64(getpid()) + 1), (0, 0)] {
      event.setIntegerValueField(.eventSourceUnixProcessID, value: sender)
      KeyFilter.plain(event, from: getpid())
      precondition(event.getIntegerValueField(.eventSourceUnixProcessID) == left)
    }
    var length = 0, read: UniChar = 0
    event.keyboardGetUnicodeString(maxStringLength: 1, actualStringLength: &length, unicodeString: &read)
    precondition(length == 1 && read == letter && event.flags.contains(.maskShift))
  }
}
