import AppKit
import WebKit

// Safari's engine for the page's tests, driven over stdin by webkit.mjs.
// WKWebView is this Mac's own WebKit. Playwright's is another build, and
// raises macOS's question about the local network; this one needs none
// (Apple's technote TN3179). The window is behind all others, never the
// active one, and a mouse or key event goes to it alone, not to the system.
// A line in is {id, page, do, ...}; a line out {id, ok | error} or {page, log | saved}.
let lines = NSLock()
func say(_ o: [String: Any]) {
  let d = (try? JSONSerialization.data(withJSONObject: o)) ?? Data("{\"error\":\"not JSON\"}".utf8)
  lines.withLock { FileHandle.standardOutput.write(d + Data("\n".utf8)) }
}
final class Window: NSWindow {
  override var canBecomeKey: Bool { true }
  // To the page it has the keyboard. To the system it hasn't.
  override var isKeyWindow: Bool { true }
  override var isMainWindow: Bool { true }
}
// An event made from a CGEvent belongs to no window until it says so.
final class Placed: NSEvent {
  nonisolated(unsafe) static var at = NSPoint.zero, over: NSWindow?
  override var locationInWindow: NSPoint { Self.at }
  override var window: NSWindow? { Self.over }
}
// WebKit asks the system which buttons are down, not the event.
@MainActor var down = 0
extension NSEvent {
  @objc class func ours() -> Int { MainActor.assumeIsolated { down } }
}
@MainActor final class Page: NSObject, WKScriptMessageHandler, WKUIDelegate, WKNavigationDelegate, WKDownloadDelegate {
  var saving: [String] = []
  let view: WKWebView, window: Window, id: Int
  init(_ id: Int, _ w: Int, _ h: Int, _ store: WKWebsiteDataStore) {
    self.id = id
    let c = WKWebViewConfiguration()
    c.websiteDataStore = store
    c.mediaTypesRequiringUserActionForPlayback = .audio // As Safari has it.
    c.preferences.isElementFullscreenEnabled = true  // As in Safari.
    let at = NSRect(x: 0, y: 0, width: w, height: h)
    let tell = """
      for (const k of ['error', 'warn', 'log']) { const old = console[k]; console[k] = (...a) => { old(...a); webkit.messageHandlers.log.postMessage([k, a.map(String).join(' ')]); }; }
      addEventListener('error', (e) => webkit.messageHandlers.log.postMessage(['pageerror', `${e.message} ${e.filename}:${e.lineno}`]));
      addEventListener('unhandledrejection', (e) => webkit.messageHandlers.log.postMessage(['pageerror', `${e.reason?.stack ?? e.reason}`]));
      """
    c.userContentController.addUserScript(WKUserScript(source: tell, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    view = WKWebView(frame: at, configuration: c)
    window = Window(contentRect: at, styleMask: [.borderless], backing: .buffered, defer: false)
    super.init()
    c.userContentController.add(self, name: "log")
    view.uiDelegate = self
    view.navigationDelegate = self
    // A page that nobody sees gets no pictures from the browser.
    let hidden = Selector(("_setWindowOcclusionDetectionEnabled:"))
    if view.responds(to: hidden) {
      typealias Set = @convention(c) (AnyObject, Selector, Bool) -> Void
      unsafeBitCast(view.method(for: hidden), to: Set.self)(view, hidden, false)
    }
    window.isReleasedWhenClosed = false
    window.contentView = view
    window.orderBack(nil)
    window.makeFirstResponder(view)
  }
  func userContentController(_: WKUserContentController, didReceive m: WKScriptMessage) { say(["page": id, "log": m.body]) }
  // Never a real microphone or camera.
  func webView(_: WKWebView, requestMediaCapturePermissionFor _: WKSecurityOrigin, initiatedByFrame _: WKFrameInfo, type _: WKMediaCaptureType,
    decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void) { decisionHandler(.deny) }

  func mouse(_ type: NSEvent.EventType, _ x: Double, _ y: Double, _ clicks: Int) {
    let e = NSEvent.mouseEvent(with: type, location: NSPoint(x: x, y: view.bounds.height - y), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
      windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: clicks, pressure: type == .leftMouseDown ? 1 : 0)!
    switch type {
    case .leftMouseDown: down |= 1
    case .leftMouseUp: down &= ~1
    case .rightMouseDown: down |= 2
    case .rightMouseUp: down &= ~2
    default: break
    }
    switch type {
    case .leftMouseDown: view.mouseDown(with: e)
    case .leftMouseUp: view.mouseUp(with: e)
    case .leftMouseDragged: view.mouseDragged(with: e)
    case .rightMouseDown: view.rightMouseDown(with: e)
    case .rightMouseUp: view.rightMouseUp(with: e)
    case .rightMouseDragged: view.rightMouseDragged(with: e)
    default: for a in view.trackingAreas { (a.owner as? NSResponder)?.mouseMoved(with: e); if !(a.owner is NSResponder) { _ = (a.owner as? NSObject)?.perform(#selector(NSResponder.mouseMoved(with:)), with: e) } }
    }
  }
  func key(_ type: NSEvent.EventType, _ code: UInt16, _ text: String, _ flags: UInt) {
    let e = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: .init(rawValue: flags), timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
      context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
    if type == .keyDown { view.keyDown(with: e) } else if type == .keyUp { view.keyUp(with: e) } else { view.flagsChanged(with: e) }
  }
  func placed(_ from: CGEvent, _ x: Double, _ y: Double) -> NSEvent {
    let e = NSEvent(cgEvent: from)!
    object_setClass(e, Placed.self)
    (Placed.at, Placed.over) = (NSPoint(x: x, y: view.bounds.height - y), window)
    return e
  }
  func wheel(_ x: Double, _ y: Double, _ dx: Double, _ dy: Double) {
    view.scrollWheel(with: placed(CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: Int32(-dy), wheel2: Int32(-dx), wheel3: 0)!, x, y))
  }
  // The middle button and the two at the side: 2, 3 and 4.
  func other(_ button: Int, _ on: Bool, _ x: Double, _ y: Double) {
    if on { down |= 1 << button } else { down &= ~(1 << button) }
    let c = CGEvent(mouseEventSource: nil, mouseType: on ? .otherMouseDown : .otherMouseUp, mouseCursorPosition: .zero, mouseButton: .center)!
    c.setIntegerValueField(.mouseEventButtonNumber, value: Int64(button))
    c.setIntegerValueField(.mouseEventClickState, value: 1)
    let e = placed(c, x, y)
    if on { view.otherMouseDown(with: e) } else { view.otherMouseUp(with: e) }
  }
  // Downloads go to a new folder.
  func webView(_: WKWebView, decidePolicyFor a: WKNavigationAction, decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
    decisionHandler(a.shouldPerformDownload ? .download : .allow)
  }
  func webView(_: WKWebView, navigationAction _: WKNavigationAction, didBecome d: WKDownload) { d.delegate = self }
  func download(_ d: WKDownload, decideDestinationUsing _: URLResponse, suggestedFilename name: String, completionHandler: @escaping @MainActor (URL?) -> Void) {
    let folder = FileManager.default.temporaryDirectory.appending(path: "webkit-\(UUID().uuidString)")
    try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    saving = [name, folder.appending(path: "file").path]
    completionHandler(folder.appending(path: "file"))
  }
  func downloadDidFinish(_: WKDownload) { say(["page": id, "saved": saving]) }
  func download(_: WKDownload, didFailWithError e: Error, resumeData _: Data?) { say(["page": id, "log": ["pageerror", "download: \(e.localizedDescription)"]]) }
}
@MainActor var pages: [Int: Page] = [:]
@MainActor var store = WKWebsiteDataStore.nonPersistent()

@MainActor func act(_ m: [String: Any]) async throws -> Any {
  let id = m["page"] as! Int
  func n(_ k: String) -> Double { (m[k] as? NSNumber)?.doubleValue ?? 0 }
  if m["do"] as! String == "new" {
    pages[id] = Page(id, Int(n("w")), Int(n("h")), store)
    return true
  }
  guard let p = pages[id] else { throw NSError(domain: "no page \(id)", code: 1) }
  switch m["do"] as! String {
  case "goto": p.view.load(URLRequest(url: URL(string: m["url"] as! String)!))
  case "script":
    p.view.configuration.userContentController.addUserScript(WKUserScript(source: m["js"] as! String, injectionTime: .atDocumentStart, forMainFrameOnly: true))
  case "reload": p.view.reload()
  case "size": p.window.setContentSize(NSSize(width: n("w"), height: n("h")))
  case "close":
    p.view.load(URLRequest(url: URL(string: "about:blank")!))
    p.window.close()
    pages[id] = nil
  case "mouse": p.mouse(NSEvent.EventType(rawValue: UInt(n("type")))!, n("x"), n("y"), Int(n("clicks")))
  case "other": p.other(Int(n("button")), n("on") == 1, n("x"), n("y"))
  case "wheel": p.wheel(n("x"), n("y"), n("dx"), n("dy"))
  case "key": p.key(NSEvent.EventType(rawValue: UInt(n("type")))!, UInt16(n("code")), m["text"] as? String ?? "", UInt(n("flags")))
  case "shot":
    let c = WKSnapshotConfiguration()
    if m["clip"] != nil { c.rect = NSRect(x: n("x"), y: n("y"), width: n("w"), height: n("h")) }
    let image = try await p.view.takeSnapshot(configuration: c)
    return NSBitmapImageRep(data: image.tiffRepresentation!)!.representation(using: .png, properties: [:])!.base64EncodedString()
  default:
    // The answer comes as text, so that anything JSON can hold arrives as it was.
    let js = "const v = await (\(m["js"] as! String))(...JSON.parse(args)); return JSON.stringify([v]);"
    return try await p.view.callAsyncJavaScript(js, arguments: ["args": m["args"] as! String], in: nil, contentWorld: .page) ?? "[null]"
  }
  return true
}

let app = NSApplication.shared
method_exchangeImplementations(class_getClassMethod(NSEvent.self, #selector(getter: NSEvent.pressedMouseButtons))!, class_getClassMethod(NSEvent.self, #selector(NSEvent.ours))!)
app.setActivationPolicy(.accessory)
Thread.detachNewThread {
  while let line = readLine() {
    guard let m = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] else { continue }
    nonisolated(unsafe) let message = m
    Task { @MainActor in
      let id = message["id"] as! Int
      do { say(["id": id, "ok": try await act(message)]) } catch {
        let e = error as NSError
        say(["id": id, "error": e.userInfo["WKJavaScriptExceptionMessage"] as? String ?? "\(e.domain) \(e.localizedDescription)"])
      }
    }
  }
  exit(0)  // Whoever drives it has gone.
}
app.run()
