import Carbon.HIToolbox
import CoreGraphics
import Foundation

private enum Route { case old, hid, session }
private let route: Route = .old

private func click(_ x: Double, _ y: Double, _ right: Bool, _ twice: Bool) -> Bool {
    let point = CGPoint(x: x, y: y)
    for count in 1...(twice ? 2 : 1) {
        guard console() == 0 else { return false }
        if route == .old {
            guard let post: UnsafeMutableRawPointer = symbol("CGPostMouseEvent") else { return false }
            let down = login_mouse(post, point, !right, right)
            let up = login_mouse(post, point, false, false)
            if down != 0 || up != 0 { return false }
        } else {
            let button: CGMouseButton = right ? .right : .left
            func event(_ kind: CGEventType) -> CGEvent? {
                CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point, mouseButton: button)
            }
            guard let down = event(right ? .rightMouseDown : .leftMouseDown),
                  let up = event(right ? .rightMouseUp : .leftMouseUp) else { return false }
            for event in [down, up] {
                event.setIntegerValueField(.mouseEventClickState, value: Int64(count))
                event.post(tap: route == .hid ? .cghidEventTap : .cgSessionEventTap)
            }
        }
    }
    return true
}

private func scroll(_ x: Double, _ y: Double, _ steps: Int8) -> Bool {
    let point = CGPoint(x: x, y: y)
    if route == .old {
        guard let move: UnsafeMutableRawPointer = symbol("CGPostMouseEvent"),
              let wheel: @convention(c) (UInt32, Int32) -> Int32 = symbol("CGPostScrollWheelEvent"),
              login_mouse(move, point, false, false) == 0, console() == 0 else { return false }
        return wheel(1, Int32(steps)) == 0
    }
    guard let event = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1,
                              wheel1: Int32(steps), wheel2: 0, wheel3: 0) else { return false }
    event.location = point
    event.post(tap: route == .hid ? .cghidEventTap : .cgSessionEventTap)
    return true
}

private func press(_ key: UInt16, _ shift: Bool, option: Bool = false) -> Bool {
    var chord: [UInt16] = []
    if shift { chord.append(56) }
    if option { chord.append(58) }
    chord.append(key)
    // Prepare every release before posting the first event.
    var actions: [(Bool) -> Bool] = []
    for code in chord {
        if route == .old {
            guard let post: @convention(c) (UInt16, UInt16, UInt32) -> Int32 = symbol("CGPostKeyboardEvent") else { return false }
            actions.append { down in post(0, code, down ? 1 : 0) == 0 }
        } else {
            guard let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
                  let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else { return false }
            var flags: CGEventFlags = []
            if shift { flags.insert(.maskShift) }
            if option && code != 56 { flags.insert(.maskAlternate) }
            down.flags = flags
            if code == 56 { flags.remove(.maskShift) }
            if code == 58 { flags.remove(.maskAlternate) }
            up.flags = flags
            actions.append { held in
                (held ? down : up).post(tap: route == .hid ? .cghidEventTap : .cgSessionEventTap)
                return true
            }
        }
    }
    var sent = 0, ok = true
    for action in actions {
        guard console() == 0 else { ok = false; break }
        sent += 1
        if !action(true) { ok = false; break }
    }
    for action in actions.prefix(sent).reversed() {
        if !action(false) { ok = false }
    }
    return ok
}

private func type(_ text: String) -> Bool {
    guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
          let property = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) else { return false }
    let data = Unmanaged<CFData>.fromOpaque(property).takeUnretainedValue()
    defer { withExtendedLifetime(source) {} }
    guard let bytes = CFDataGetBytePtr(data) else { return false }
    let layout = UnsafeRawPointer(bytes).assumingMemoryBound(to: UCKeyboardLayout.self)
    let keyboard = UInt32(LMGetKbdType())
    var keys: [Unicode.Scalar: (UInt16, Bool, Bool)] = [:]
    // Only printing keys. A dead key would change what the next press means.
    let printing = Array(UInt16(0)...50) + [93, 94, 95]
    for modifiers: UInt32 in [0, 2, 8, 10] {
        for code in printing where code != 36 && code != 48 {
            var state: UInt32 = 0, length = 0
            var units = [UniChar](repeating: 0, count: 8)
            guard UCKeyTranslate(layout, code, UInt16(kUCKeyActionDown), modifiers, keyboard,
                                 0, &state, units.count, &length, &units) == noErr, state == 0, length > 0 else { continue }
            let result = String(decoding: units.prefix(length), as: UTF16.self).unicodeScalars
            if result.count == 1, let scalar = result.first, keys[scalar] == nil {
                keys[scalar] = (code, modifiers & 2 != 0, modifiers & 8 != 0)
            }
        }
    }
    guard text.unicodeScalars.allSatisfy({ keys[$0] != nil }) else { return false }
    for scalar in text.unicodeScalars {
        guard let (key, shift, option) = keys[scalar], press(key, shift, option: option) else { return false }
    }
    return true
}

@_cdecl("login_input")
func input(_ stream: UInt64, _ key: UInt8, _ x: Double, _ y: Double, _ steps: Int8, _ right: Bool,
           _ twice: Bool, _ text: UnsafePointer<CChar>?, _ enter: Bool) -> Bool {
    DispatchQueue.main.sync {
        guard current(stream) else { return false }
        if let text { return type(String(cString: text)) && (!enter || press(36, false)) }
        if key != 0 {
            // In say::Key order. BackTab is Shift-Tab.
            let codes: [UInt16] = [36, 48, 48, 53, 51, 117, 123, 124, 126, 125, 115, 119]
            return key <= codes.count && press(codes[Int(key)-1], key == 3)
        }
        return steps == 0 ? click(x, y, right, twice) : scroll(x, y, steps)
    }
}
