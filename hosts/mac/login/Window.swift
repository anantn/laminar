import AppKit

// Accessibility can still press the buttons directly. Refusing joins from
// this Mac keeps such a program from being the other device too.
private final class JoinWindow: NSWindow {
    let from = NSTextField(labelWithString: "")
    let detail = NSTextField(wrappingLabelWithString: "")
    let no = NSButton()
    var asks = false

    // Whoever controls this Mac with Laminar can still decline. Only the wish counts:
    // the event itself could carry any character, whatever its key is.
    private func declines(_ event: NSEvent) -> Bool {
        func hits(_ button: NSButton?) -> Bool {
            guard let button, !button.isHidden else { return false }
            return button.convert(button.bounds, to: nil).contains(event.locationInWindow)
        }
        if event.type == .keyDown && event.keyCode == 53 || event.type == .leftMouseDown && hits(no) {
            no.performClick(nil)
        } else if event.type == .leftMouseDown && hits(standardWindowButton(.closeButton)) {
            performClose(nil)
        } else {
            return false
        }
        return true
    }

    // No event of a program goes on while the digits are asked for.
    private func ignore(_ event: NSEvent) -> Bool {
        switch event.type {
        case .keyDown, .keyUp, .flagsChanged, .leftMouseDown, .leftMouseUp, .leftMouseDragged,
             .rightMouseDown, .rightMouseUp, .rightMouseDragged, .otherMouseDown, .otherMouseUp,
             .otherMouseDragged, .mouseMoved, .mouseEntered, .mouseExited, .scrollWheel:
            guard asks, let cg = event.cgEvent, cg.getIntegerValueField(.eventSourceUnixProcessID) != 0 else { return false }
            // Not over the address, and not for a program that only moves the mouse.
            if !declines(event), !from.isHidden, [.keyDown, .leftMouseDown].contains(event.type) {
                detail.stringValue = "Type the code on this Mac’s keyboard."
            }
            return true
        default:
            return false
        }
    }

    override func sendEvent(_ event: NSEvent) {
        if !ignore(event) { super.sendEvent(event) }
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        ignore(event) || super.performKeyEquivalent(with: event)
    }
}

// The elevated process owns the field, the buttons and the listening socket.
private final class Window: NSObject, NSWindowDelegate, NSTextFieldDelegate {
    static let shared = Window()
    let panel = JoinWindow(contentRect: NSRect(x: 0, y: 0, width: 420, height: 268),
                           styleMask: [.titled, .closable], backing: .buffered, defer: false)
    let head = NSTextField(wrappingLabelWithString: "")
    var detail: NSTextField { panel.detail }
    var from: NSTextField { panel.from }
    let digits = NSTextField()
    var no: NSButton { panel.no }
    let yes = NSButton()
    private var finished = false
    private var status: Int32 = 0

    override init() {
        super.init()
        panel.delegate = self
        panel.title = "Laminar"
        panel.isReleasedWhenClosed = false
        head.font = .boldSystemFont(ofSize: 17)
        detail.font = .systemFont(ofSize: 13)
        from.font = .systemFont(ofSize: 12)
        from.textColor = .secondaryLabelColor
        for label in [head, detail, from] {
            label.alignment = .center
            label.preferredMaxLayoutWidth = 368
        }
        digits.font = .monospacedDigitSystemFont(ofSize: 26, weight: .medium)
        digits.alignment = .center
        digits.delegate = self
        digits.setAccessibilityLabel("4 digits")
        digits.widthAnchor.constraint(equalToConstant: 124).isActive = true
        for button in [yes, no] {
            button.bezelStyle = .rounded
            button.target = self
            button.action = #selector(answer(_:))
            button.widthAnchor.constraint(greaterThanOrEqualToConstant: 94).isActive = true
        }
        no.keyEquivalent = "\u{1b}"
        yes.keyEquivalent = "\r"
        let buttons = NSStackView(views: [no, yes])
        buttons.spacing = 12
        let stack = NSStackView(views: [head, detail, digits, from, buttons])
        stack.orientation = .vertical
        stack.spacing = 14
        stack.alignment = .centerX
        let view = panel.contentView!
        view.addSubview(stack)
        stack.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            stack.widthAnchor.constraint(lessThanOrEqualToConstant: 376)
        ])
        panel.center()
        panel.level = .floating
    }

    func show(_ title: String, _ note: String, _ source: String, _ cancel: String, _ accept: String, _ asks: Bool) {
        panel.standardWindowButton(.closeButton)?.isEnabled = !cancel.isEmpty || !accept.isEmpty
        head.stringValue = title
        detail.stringValue = note
        detail.isHidden = note.isEmpty
        from.stringValue = source
        from.isHidden = source.isEmpty
        panel.asks = asks
        digits.stringValue = ""
        digits.isHidden = !asks
        digits.isEnabled = asks
        finished = !asks && !accept.isEmpty
        status = accept == "Close" ? 1 : 0
        no.title = cancel
        no.isHidden = cancel.isEmpty
        no.isEnabled = true
        yes.title = accept
        yes.isHidden = accept.isEmpty
        yes.isEnabled = !asks
        panel.makeKeyAndOrderFront(nil)
        // macOS doesn't let a program that was started this way come forward by itself.
        panel.orderFrontRegardless()
        if asks { panel.makeFirstResponder(digits) }
        NSApp.activate()
    }

    func controlTextDidChange(_ notification: Notification) {
        let value = digits.stringValue.filter { $0.isASCII && $0.isNumber }.prefix(4)
        if value != digits.stringValue { digits.stringValue = String(value) }
        yes.isEnabled = value.count == 4
    }

    @objc func answer(_ sender: NSButton) {
        guard sender.isEnabled, !sender.isHidden else { return }
        if finished || digits.isHidden { exit(status) }
        no.isEnabled = false
        yes.isEnabled = false
        digits.isEnabled = false
        login_reply(sender === yes ? digits.stringValue : "no")
        digits.stringValue = ""
    }

    func windowWillClose(_ notification: Notification) { exit(status) }
}

@_cdecl("login_page")
func page(_ head: UnsafePointer<CChar>, _ note: UnsafePointer<CChar>, _ from: UnsafePointer<CChar>,
          _ no: UnsafePointer<CChar>, _ yes: UnsafePointer<CChar>, _ asks: Bool) {
    DispatchQueue.main.sync {
        Window.shared.show(String(cString: head), String(cString: note), String(cString: from),
                           String(cString: no), String(cString: yes), asks)
    }
}
