import AppKit
import Network
import os
import MetalKit
import ScreenCaptureKit

let flags = CommandLine.arguments
private let skipLaunch = skipHostLaunch(
  flags,
  home: ProcessInfo.processInfo.environment["LAMINAR_SHARE_HOME"].map { URL(fileURLWithPath: $0) }
    ?? FileManager.default.homeDirectoryForCurrentUser,
  exists: FileManager.default.fileExists(atPath:))
#if FIXTURE
  let demo = flags.contains("--pages")
  let scratch = flags.contains("--scratch")
  let viewOnly = !flags.contains("--allow-input") || flags.contains("--view-only")
  let mirrorTest = flags.contains("--mirror-test")
  let automatic = flags.contains("--pair-auto")
#else
  typealias Target = Never
  let demo = false
  let scratch = false
  let mirrorTest = false
  let viewOnly = true
  let automatic = false
#endif
let desktop = !demo && !scratch && !flags.contains("--display") && !flags.contains("--window")
let mode = argument("--desktop") ?? "main"
// An opt-in second listener has its own pairing. Never replace a phone's vault.
let desktopViewer = flags.contains("--desktop-viewer")
// Started by another host of this Mac, for one more of its monitors in the same viewer
// (live_beside). It keeps nothing on file and has no menu: the display for the viewer,
// sound, clipboard, files and pairing stay with the first one.
let beside = argument("--beside")
// `--bind auto:PORT`, what the Laminar app starts: Tailscale's address when
// Tailscale runs, with --lan this network's too, and always this Mac itself.
// The core follows them as they come and go (listen.rs), so none is needed yet.
let bind = argument("--bind") ?? "127.0.0.1:49761"
let followsNetwork = bind.hasPrefix("auto:")
// The app keeps the one address an earlier host was set to. Once this Mac no
// longer has it, Tailscale's is used, so moving the Mac locks nobody out.
let kept: String? = {
  guard flags.contains("--share"), !followsNetwork, let colon = bind.lastIndex(of: ":") else { return nil }
  let host = String(bind[..<colon])
  var ip = in_addr()
  guard inet_pton(AF_INET, host, &ip) == 1, ip.s_addr != 0, !host.hasPrefix("127.") else { return nil }
  return host
}()
let address = followsNetwork ? "127.0.0.1:" + bind.dropFirst(5)
  : kept.map { "127.0.0.1" + bind.dropFirst($0.count) } ?? bind
let loopbackTest = loopbackOnly(address, follows: followsNetwork || kept != nil, flags: flags)
let control = desktopControlRequested(
  flags, desktop: desktop, local: !followsNetwork && kept == nil && address.hasPrefix("127."))

final class Sink: NSObject, SCStreamOutput, SCStreamDelegate {
  let lock = NSLock()
  let failure = CaptureFailure()
  var latest: CMSampleBuffer?
  /// Set once, before the capture starts.
  var ahead: Ahead?
  private var work: Ahead.Work?
  #if FIXTURE
    static let blind = argument("--blind").flatMap(Int.init) ?? 0
  #endif
  #if FIXTURE
    private let comparison = flags.contains("--compare-seconds")
  #else
    private let comparison = false
  #endif
  private var callbackTime: UInt64 = 0
  private var began = false, tries = 0, next = 1.0
  /// False after giving up on a picture.
  var seen: Bool { tries < 5 || lock.withLock { began } }
  /// True when macOS never sent a picture, which it did once for a virtual
  /// display that had just been made. Starting the capture again gets one, and
  /// an unchanged screen would otherwise stay empty in the viewer.
  func stuck(_ elapsed: Double, _ stream: SCStream) -> Bool {
    guard !lock.withLock({ began }), elapsed >= next else { return false }
    if tries == 4 { tries = 5; return true }
    guard tries < 4 else { return false }
    tries += 1
    next = elapsed + 1.5
    print("No picture from macOS, starting the capture again", tries)
    nonisolated(unsafe) let stream = stream
    Task {
      try? await stream.stopCapture()
      do { try await stream.startCapture() } catch { self.failure.record(error) }
    }
    return false
  }
  func stream(_ stream: SCStream, didStopWithError error: Error) {
    failure.record(error)
  }
  func stream(
    _ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType
  ) {
    #if FIXTURE
      if tries < Sink.blind { return }  // for a trial of a capture that sends nothing
    #endif
    guard sample.isValid, sample.presentationTimeStamp.isNumeric,
      let info =
        (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
        as? [[SCStreamFrameInfo: Any]])?.first,
      let status = info[.status] as? Int,
      status == SCFrameStatus.complete.rawValue || status == SCFrameStatus.started.rawValue,
      sample.imageBuffer != nil
    else { return }
    lock.withLock {
      began = true
      if mirrorTest {
        FileHandle.standardError.write(
          Data(
            "capture,\(UInt64(sample.presentationTimeStamp.seconds * 1e9)),\(latest != nil)\n".utf8)
        )
      }
      // A display PTS can be in the future on loopback. Measure from
      // arrival at the capture callback for the comparison only.
      if comparison { callbackTime = DispatchTime.now().uptimeNanoseconds }
      let time = UInt64(sample.presentationTimeStamp.seconds * 1e9)
      work = comparison ? nil : ahead?.start(sample.imageBuffer!, time, replaced: latest == nil ? nil : work)
      latest = sample
    }
  }
  func deliver(_ session: Session, _ scene: UInt32, _ width: Int, _ height: Int) {
    guard
      let (sample, t, work) = lock.withLock({ () -> (CMSampleBuffer, UInt64, Ahead.Work?)? in
        guard let s = latest else { return nil }
        latest = nil
        return (s, comparison ? callbackTime : UInt64(s.presentationTimeStamp.seconds * 1e9), work)
      }),
      let image = sample.imageBuffer, CVPixelBufferGetWidth(image) == width,
      CVPixelBufferGetHeight(image) == height,
      CVPixelBufferLockBaseAddress(image, .readOnly) == 0
    else { return }
    defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
    #if EMULATE
      recordSource(image, t)
    #endif
    if let work {
      layer_ahead(UnsafeRawPointer(Unmanaged.passUnretained(work.image).toOpaque()), work.command)
    } else { layer_ahead(nil, nil) }
    func submit(_ src: UnsafePointer<UInt8>) -> Int32 {
      let stride = CVPixelBufferGetBytesPerRow(image)
      // Not worth waiting for: comparing here takes about as long.
      guard let work, scene == 0, let map = work.changes() else { return live_frame(session.handle, src, stride, t, scene) }
      return live_frame_mapped(session.handle, src, stride, t, work.from, map)
    }
    guard let src = CVPixelBufferGetBaseAddress(image)?.assumingMemoryBound(to: UInt8.self), submit(src) >= 0 else {
      // Or it would be coded in the place of an older one.
      layer_ahead(nil, nil)
      failure.record(CocoaError(.fileReadUnknown))
      return
    }
  }
}

extension NSScreen {
  var displayID: CGDirectDisplayID {
    deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as! UInt32
  }
}

private func pairingPrompt(_ event: Int32, _ bytes: UnsafePointer<CChar>?, _ seconds: UInt32)
  -> Int32
{
  let text = String(cString: bytes!)
  #if FIXTURE
    if automatic, let path = argument("--trial-pipe") {
      if event == 1 {
        DispatchQueue.global().async {
          if let pipe = FileHandle(forWritingAtPath: path) {
            pipe.write(Data(text.utf8))
            pipe.closeFile()
          }
        }
      }
      return 1
    }
  #endif
  // The rest is a code of this Mac's own, which only a test host has.
  if event == 6 { return HostMenu.letIn(text) }
  guard [0, 5].contains(event) else { return 0 }
  return DispatchQueue.main.sync { HostMenu.shared.prompt(event, text, seconds) }
}

#if FIXTURE
  /// A trial's input goes to the test's own programs and to nothing else: one must
  /// be in front, and one's window the topmost under the pointer. PID or PID,PID.
  let inputOwners = (argument("--input-window") ?? "").split(separator: ",").compactMap { pid_t($0) }
  @MainActor private func inputAllowed(_ e: CGEvent) -> Bool {
    if [.leftMouseUp, .rightMouseUp, .otherMouseUp, .keyUp].contains(e.type) { return true }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let mouse = ![.keyDown, .flagsChanged].contains(e.type)
    var under = inputOwners.first
    if mouse {
      let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
      under = all.first {
        // macOS's own overlays, above every app, let clicks through.
        ($0[kCGWindowAlpha as String] as? Double ?? 1) > 0
          && $0[kCGWindowOwnerName as String] as? String != "Window Server"
          && CGRect(dictionaryRepresentation: $0[kCGWindowBounds as String] as! CFDictionary)?.contains(e.location) == true
      }?[kCGWindowOwnerPID as String] as? pid_t
    }
    if let front, let under, inputOwners.contains(front), inputOwners.contains(under) { return true }
    print("REFUSED input: front", front ?? 0, "under", under ?? 0, "at", e.location)
    return false
  }
#endif

@MainActor private func reportCursor(
  _ display: CGDirectDisplayID, _ session: Session, position: Bool
) {
  let bounds = CGDisplayBounds(display)
  // macOS reports no system cursor while it is obscured after typing, and
  // sometimes after a session restarts. The position stays valid then, so
  // draw the arrow rather than hiding the viewer's pointer.
  guard let point = CGEvent(source: nil)?.location, bounds.contains(point) else {
    if position { _ = live_pointer(session.handle, -1, -1) }
    return
  }
  defer {
    if position {
      _ = live_pointer(
        session.handle, min(1, Float((point.x - bounds.minX) / (bounds.width - 1))),
        min(1, Float((point.y - bounds.minY) / (bounds.height - 1))))
    }
  }
  let cursor = NSCursor.currentSystem ?? .arrow
  let image = cursor.image
  let w = max(1, Int(image.size.width)), h = max(1, Int(image.size.height))
  guard w <= SPRITE_SOURCE, h <= SPRITE_SOURCE else { return }
  var meta = Sprite(
    width: UInt32(w), height: UInt32(h),
    hot_x: UInt32(max(0, min(w - 1, Int(cursor.hotSpot.x)))),
    hot_y: UInt32(max(0, min(h - 1, Int(cursor.hotSpot.y)))),
    desktop_w: UInt32(bounds.width), desktop_h: UInt32(bounds.height))
  if let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil),
    let context = CGContext(
      data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
      space: CGColorSpaceCreateDeviceRGB(),
      bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue
        | CGBitmapInfo.byteOrder32Little.rawValue)
  {
    context.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))
    _ = live_sprite(session.handle, &meta, context.data!.assumingMemoryBound(to: UInt8.self))
  }
}

// The callbacks run synchronously on the session worker.
private final class MacIO {
  var ready: () -> Bool = { false }
  var running: () -> Bool = { true }
  var service: (Double) -> Void = { _ in }
  var input: (Action) -> Bool = { _ in false }
  var controller: (Pad) -> Void = { _ in }
  var cursor: (Bool) -> Void = { _ in }
  static func get(_ raw: UnsafeMutableRawPointer?) -> MacIO {
    Unmanaged<MacIO>.fromOpaque(raw!).takeUnretainedValue()
  }
  func run(_ handle: OpaquePointer) {
    withExtendedLifetime(self) {
      live_host_run(handle, Unmanaged.passUnretained(self).toOpaque(),
        { MacIO.get($0).running() }, { MacIO.get($0).ready() },
        { ctx, _, elapsed in MacIO.get(ctx).service(Double(elapsed) * 1e-9); return 150 })
    }
  }
}

@main struct Host {
  // Main thread only: SIGTERM arrived, and whether a session is being served.
  nonisolated(unsafe) static var quitting = false
  @MainActor static func leave(_ why: Int32) {
    if !HostMenu.serving { exit(0) }
    quitting = true
    HostMenu.shared.endFor(why)
  }
  #if FIXTURE
    @MainActor static var pages: Pages?
  #endif
  // The app's launch agent (clients/apple/Share.swift) runs this program and not
  // `open`, so that Login Items can show it as Laminar. Going through `open` is
  // what makes macOS attribute Screen Recording to this app.
  static func throughOpen() {
    let key = "LAMINAR_THROUGH_OPEN", sock = "LAMINAR_SHARE_SOCK"
    let environment = ProcessInfo.processInfo.environment
    // Only as the agent starts it: a helper of an older host may have the key too.
    guard let logs = environment[key], flags.dropFirst().first == "--desktop" else { return }
    unsetenv(key)  // or the host that `open` starts would do this again
    var words = ["open", "-n", "-W", "--stdout", logs + "/host.out", "--stderr", logs + "/host.err"]
    if let path = environment[sock] { words += ["--env", "\(sock)=\(path)"] }
    // launchd says which agent this is.
    words += ["--env", ShareEngine.kept + "=" + (environment["XPC_SERVICE_NAME"] ?? "")]
    var all = (words + [Bundle.main.bundlePath, "--args"] + flags.dropFirst()).map { strdup($0) } + [nil]
    execv("/usr/bin/open", &all)
    exit(1)
  }
  @MainActor static func main() {
    if skipLaunch { exit(0) }
    let done = live_recognize()
    if done >= 0 { exit(done) }
    throughOpen()
    Say.start()
    if Array(flags.dropFirst()) == [Speakers.argument] {
      Speakers.guardOutput(DefaultOutput())
      return
    }
    if Array(flags.dropFirst()) == [DefaultInput.argument] {
      DefaultInput.guardInput()
      return
    }
    // The four digits that a new device shows, on a Mac without a screen (over SSH): `--pair 1234 [NUMBER]`.
    if let at = flags.firstIndex(of: "--pair"), flags.count > at + 1, flags[at + 1].first?.isNumber == true {
      exit(live_share_type_code(flags[at + 1], flags.count > at + 2 ? UInt32(flags[at + 2]) ?? 0 : 0) == 1 ? 0 : 1)
    }
    // Only looks, and never asks.
    if Array(flags.dropFirst()) == [ShareEngine.screenCheck] {
      print(CGPreflightScreenCaptureAccess() ? "allowed" : "not allowed")
      exit(CGPreflightScreenCaptureAccess() ? 0 : 1)
    }
    if Array(flags.dropFirst()) == [ScreenChild.argument] { return ScreenChild.run() }
    if Array(flags.dropFirst()) == [ScreenChild.restore] { return ScreenChild.restoreNow() }
    if Array(flags.dropFirst()) == ScreenChild.recovery { return ScreenChild.restoreNow(onlyIfIdle: true) }
    #if FIXTURE
      if flags.contains(ScreenChild.state) { return ScreenChild.printState() }
      if flags.contains(ScreenChild.black) { return ScreenChild.blacken() }
      if flags.contains("--window-check") { return SystemWindows().check() }
      if flags.contains(ScreenChild.key) { return ScreenChild.press() }
      if let dir = argument("--audio-test") {
        do { try HostAudio.loopback(dir) } catch {
          print(error)
          exit(1)
        }
        return
      }
    #endif
    DefaultInput.putBack()
    let app = NSApplication.shared
    Task { @MainActor in
      do {
        #if FIXTURE
          if flags.contains("--sound-loss-test") { try await HostAudio.lossTest() }
        #endif
        try await run()
        exit(0)
      } catch {
        print(error)
        exit(1)
      }
    }
    app.run()
  }
  #if FIXTURE
    @MainActor static var editor: Scratch?
    @MainActor static var owned: PageWindow?
  #else
    @MainActor static var owned: NSWindow? { nil }
  #endif
  @MainActor static let screen = SessionScreen()
  /// Pixels per point: 2 for a viewer with a dense screen, as its own desktop has.
  /// The size is in pixels already, whether the viewer asked in pixels (Mac) or in
  /// points with a preferred scale (phones), so it is never doubled here.
  static func backing(_ s: Settings) -> Int { s.scale >= 2 ? 2 : 1 }
  /// For test pages. A desktop session uses `screen`.
  @MainActor static func virtualDisplay(_ w: UInt32, _ h: UInt32, scale: UInt32 = 1) async throws -> CGDirectDisplayID?
  {
    let size = CGSize(width: Int(w / scale), height: Int(h / scale))
    // macOS remembers mirroring per monitor. Test pages need their own.
    let id = configureDisplay(w, h, scale, 60, 3)
    if id != 0 {
      for attempt in 0..<20 {
        try await Task.sleep(nanoseconds: 100_000_000)
        if attempt == 2 {
          let modes = CGDisplayCopyAllDisplayModes(id, nil) as? [CGDisplayMode] ?? []
          print(
            "Requested", id, size, "current", CGDisplayBounds(id), "modes",
            modes.map { [$0.width, $0.height, $0.pixelWidth, $0.pixelHeight] })
          if let native = modes.first(where: {
            $0.width == w / scale && $0.height == h / scale && $0.pixelWidth == w && $0.pixelHeight == h
          }) {
            print("Select mode", CGDisplaySetDisplayMode(id, native, nil).rawValue)
          }
        }
        if let screen = NSScreen.screens.first(where: { $0.displayID == id }),
          screen.frame.size == size, screen.backingScaleFactor == CGFloat(scale),
          CGDisplayIsInMirrorSet(id) == 0
        {
          return id
        }
      }
      releaseDisplay()
    }
    return nil
  }
  @MainActor static func arrange(_ settings: Settings, hz: Int, _ session: OpaquePointer, _ ended: DispatchWorkItem) async throws -> (
    SCContentFilter, Target?, Float, CGDirectDisplayID?
  ) {
    guard !ended.isCancelled else { throw CancellationError() }
    var w = settings.width
    var h = settings.height
    #if FIXTURE
      let size = CGSize(width: Int(w), height: Int(h))
    #endif
    var display: CGDirectDisplayID?
    #if FIXTURE
      if let window = owned {
        window.orderOut(nil)
        if demo, let value = mirrorTest ? "main" : argument("--display") {
          let id = value == "main" ? CGMainDisplayID() : UInt32(value)
          guard let screen = NSScreen.screens.first(where: { $0.displayID == id }),
            screen.frame.size == size, screen.backingScaleFactor == 1, settings.scale == 1
          else {
            print("Page display must match the requested size at 1×", size)
            throw CocoaError(.featureUnsupported)
          }
          display = id
          window.level = .statusBar
          window.setFrame(screen.frame, display: true)
        } else if !flags.contains("--window-only") {
          if let id = try await virtualDisplay(w, h),
            let screen = NSScreen.screens.first(where: { $0.displayID == id })
          {
            display = id
            window.level = .statusBar
            window.setFrame(screen.frame, display: true)
          }
        }
        if display == nil {
          print(
            "Virtual display unavailable or disabled. Falling back to view-only window capture.")
          window.level = .normal
          window.setFrame(NSRect(origin: CGPoint(x: 60, y: 80), size: size), display: true)
        }
        // Desktop modes expose 1x or 2x backing. Render the content at the
        // requested point scale on a pixel-for-pixel mode, including 3x.
        let scale = CGFloat(settings.scale)
        if let editor {
          editor.font = NSFont.systemFont(ofSize: 18 * scale)
          editor.textContainerInset = CGSize(
            width: (w > h ? 64 : 18) * scale, height: (w > h ? 58 : 116) * scale)
          editor.textContainer?.widthTracksTextView = true
          editor.textContainer?.containerSize = CGSize(
            width: editor.bounds.width - 2 * editor.textContainerInset.width,
            height: CGFloat.greatestFiniteMagnitude)
          editor.scrollRangeToVisible(editor.selectedRange())
        }
        if let pages {
          pages.last = ""
          pages.web.pageZoom = scale
          pages.render(0, 1)
        }
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(editor ?? window.contentView)
        NSApp.activate(ignoringOtherApps: true)
        try await Task.sleep(nanoseconds: 350_000_000)
      }
    #endif
    if desktop {
      // Before anything asks for the displays: a sleeping one can't be captured.
      if !(await wakeDisplays()) { note("The displays stay off") }
      guard !ended.isCancelled else { throw CancellationError() }
      if settings.phone_session != 0 {
        let scale = backing(settings)
        // 2x needs even sides: one pixel more, which the capture leaves out.
        (w, h) = scale == 2 ? (w + w % 2, h + h % 2) : (w, h)
        display = try await screen.show(ScreenSize(width: Int(w), height: Int(h), scale: scale, hz: hz > 60 ? 120 : 60, dark: settings.phone_session == 2))
      } else {
        if screen.active { await screen.end() }
        display = Monitors.shown(session)
      }
      OneApp.screen = display ?? CGMainDisplayID()
    }
    guard !ended.isCancelled else { throw CancellationError() }
    let content = try await SCShareableContent.excludingDesktopWindows(
      !desktop && !mirrorTest, onScreenWindowsOnly: true)
    if desktop || mirrorTest {
      guard let id = display, let d = content.displays.first(where: { $0.displayID == id }),
        let current = CGDisplayCopyDisplayMode(id),
        // This Mac's own screen may be larger than a session: the capture scales it.
        settings.phone_session != 0 && !mirrorTest
          ? (current.pixelWidth, current.pixelHeight) == (Int(w), Int(h))
          : Monitors.streamed(current.pixelWidth, current.pixelHeight) == (Int(w), Int(h)),
        !mirrorTest || (owned?.isVisible == true && owned?.frame == owned?.screen?.frame)
      else { throw CocoaError(.featureUnsupported) }
      note("Desktop", settings.phone_session != 0 ? "viewer's size" : "own screen", id, d.frame, "pixels", w, h, "separate cursor")
      return (SCContentFilter(display: d, excludingWindows: []), nil, 0, id)
    }
    #if FIXTURE
      if let window = owned,
        let w = content.windows.first(where: {
          $0.windowID == window.windowNumber && $0.owningApplication?.processID == getpid()
        })
      {
        let scale = CGFloat(settings.scale)
        let font = editor?.font ?? NSFont(name: "Menlo", size: 17 * scale)!
        if let id = display, let d = content.displays.first(where: { $0.displayID == id }),
          w.frame == d.frame
        {
          print(
            argument("--display") == nil ? "Virtual display" : "Physical display",
            id, d.frame, "scale", settings.scale, "view-only", viewOnly)
          return (
            SCContentFilter(display: d, including: [w]), viewOnly ? nil : Target(window, id, scale),
            Float(font.xHeight), nil
          )
        }
        if argument("--display") != nil { throw CocoaError(.fileReadUnknown) }
        print("Window fallback, view-only", w.frame)
        return (
          SCContentFilter(desktopIndependentWindow: w), nil,
          Float(font.xHeight * size.height / w.frame.height), nil
        )
      }
    #endif
    if owned == nil, let id = argument("--display").flatMap(UInt32.init),
      let d = content.displays.first(where: { $0.displayID == id })
    {
      return (SCContentFilter(display: d, excludingWindows: []), nil, 0, nil)
    }
    if owned == nil, let id = argument("--window").flatMap(UInt32.init),
      let w = content.windows.first(where: { $0.windowID == id })
    {
      return (SCContentFilter(desktopIndependentWindow: w), nil, 0, nil)
    }
    throw CocoaError(.fileNoSuchFile)
  }
  static func reportDirectory() -> String {
    if let path = argument("--report-dir") { return path }
    // Both the app launcher and shell trials redirect the host log.
    for fd in [STDERR_FILENO, STDOUT_FILENO] {
      var info = stat()
      var path = [CChar](repeating: 0, count: Int(MAXPATHLEN))
      if fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
        fcntl(fd, F_GETPATH, &path) == 0
      {
        return URL(fileURLWithPath: String(cString: path)).deletingLastPathComponent().path
      }
    }
    return FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent("Library/Logs/laminar-host").path
  }
  @MainActor static func run() async throws {
    setbuf(stdout, nil)
    #if EMULATE
      // A Finder launch has no fixture arguments. Reject it before opening
      // windows, requesting any permissions or starting a listener.
      guard address == "127.0.0.1:49785", demo, !control,
        viewOnly, flags.contains("--window-only"), flags.contains("--relay-test"),
        argument("--trial-pipe") != nil, argument("--epoch").flatMap(Double.init)?.isFinite == true,
        FileManager.default.isWritableFile(atPath: reportDirectory() + "/source.raw")
      else {
        print("This trial requires a local test connection. Run clients/apple/emulate.sh <profile>.")
        exit(2)
      }
    #endif
    #if FIXTURE
      guard !control || !inputOwners.isEmpty, automatic || flags.contains("--compare-seconds"),
        !mirrorTest
          || (demo && mode == "main" && flags.contains("--relay-test")
            && viewOnly && !flags.contains("--display")),
        !demo || !flags.contains("--display") || viewOnly
      else { exit(2) }
      let comparison = argument("--compare-seconds").flatMap(Int.init)
      if flags.contains("--compare-seconds") || flags.contains("--pages-only") {
        guard let seconds = comparison, (4...240).contains(seconds), desktop, mode == "main",
          !control, viewOnly
        else {
          throw CocoaError(.featureUnsupported)
        }
        _ = try Pages.comparisonScreen()
        pages = try Pages()
        if flags.contains("--pages-only") {
          try await pages!.compare(seconds: seconds)
          return
        }
      }
      if !CGPreflightScreenCaptureAccess() {
        print("Screen Recording unavailable. Skipping capture trial.")
        exit(1)
      }
    #endif
    if Array(flags.dropFirst()) == ["--setup"] { await ShareEngine.setUp() }
    if flags.contains("--request-permissions") {
      // Ask once for both grants; macOS keys them to this signed bundle.
      let screen = CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess()
      let access = ControlAccess.request()
      print("Screen Recording:", screen ? "granted" : "requested")
      print("\(ControlAccess.title):", access ? "granted" : "requested")
      return
    }
    if flags.contains("--list") {
      let content = try await SCShareableContent.excludingDesktopWindows(
        true, onScreenWindowsOnly: true)
      for d in content.displays { print("display", d.displayID) }
      for w in content.windows where w.windowLayer == 0 {
        print("window", w.windowID, w.owningApplication?.applicationName ?? "")
      }
      return
    }
    guard ["main", "virtual"].contains(mode),
      !flags.contains("--desktop") || argument("--desktop") != nil,
      desktop || !flags.contains("--desktop") || mirrorTest,
      desktop || !flags.contains("--control"),
      [desktop, demo, scratch, !demo && flags.contains("--display"), flags.contains("--window")]
        .filter({ $0 }).count == 1
    else {
      print(
        "Select --desktop main|virtual [--view-only], --display ID or --window ID"
      )
      exit(2)
    }
    #if FIXTURE
      if control && inputOwners.isEmpty { print("A trial controls only its own window: --input-window PID"); exit(2) }
    #endif
    if control {
      ControlExit.install()
      NSApp.setActivationPolicy(.accessory)
      if !ControlAccess.whole {
        print(
          "Allow \(Bundle.main.executablePath ?? flags[0]) in System Settings → Privacy & Security → \(ControlAccess.title)\(ControlAccess.asksWhichApps ? ", for all apps" : ""), then reconnect. Until then viewers can't use the mouse and keyboard everywhere."
        )
      }
    }
    #if FIXTURE
      if demo || scratch { NSApp.setActivationPolicy(.regular) }
      if demo {
        pages = try Pages()
        owned = pages?.window
      }
      if scratch {
        let window = PageWindow(
          contentRect: NSRect(x: 0, y: 0, width: 400, height: 800), styleMask: .borderless,
          backing: .buffered, defer: false)
        let scroll = NSScrollView(frame: window.contentView!.bounds)
        window.contentView = scroll
        let text = Scratch(frame: scroll.bounds)
        text.isRichText = false
        text.isVerticallyResizable = true
        text.autoresizingMask = [.width]
        text.maxSize = CGSize(
          width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        text.backgroundColor = NSColor(srgbRed: 0.97, green: 0.975, blue: 0.99, alpha: 1)
        text.textColor = NSColor(srgbRed: 0.09, green: 0.15, blue: 0.25, alpha: 1)
        text.insertionPointColor = .systemBlue
        text.isAutomaticTextReplacementEnabled = false
        text.isAutomaticSpellingCorrectionEnabled = false
        scroll.documentView = text
        scroll.drawsBackground = false
        text.string = "Local typing test\n"
        if flags.contains("--long-test") {
          text.string +=
            "\nNotes from the field\n\nThe path starts at the footbridge and follows the river north.\n\n"
          text.string +=
            "08:15   Clear skies by the water.\n09:30   Crossed the old mill road.\n10:10   Stopped at the overlook.\n"
          text.string += String(repeating: "\n", count: 11) + "End of the scratch document.\n"
        }
        text.setSelectedRange(NSRange(location: text.string.utf16.count, length: 0))
        if flags.contains("--selection-test") {
          text.setSelectedRange(NSRange(location: 6, length: 6))
        }
        editor = text
        owned = window
      }
    #endif
    let loopbackAccount = address == "127.0.0.1:49761" ? "test-host" : "test-" + address
    let test = loopbackTest
    #if FIXTURE
      guard
        !automatic
          // Control only with --input-window: inputAllowed then lets nothing
          // through but to the test's own window.
          || (address == "127.0.0.1:49785" && (!control || !inputOwners.isEmpty)
            && argument("--trial-pipe") != nil)
      else { exit(2) }
      let session = Session(
        host: true,
        account: automatic ? loopbackAccount + UUID().uuidString : (test ? loopbackAccount : "host")
      )
    #else
      guard !desktopViewer || (desktop && mode == "virtual" && argument("--bind") != nil) else {
        print("--desktop-viewer requires --desktop virtual and its own --bind address")
        exit(2)
      }
      let account = beside != nil ? "beside" : desktopViewer ? "desktop-viewer" : "host"
      let session = Session(host: true, account: test && beside == nil ? loopbackAccount : account)
      if !test && account == "host" {
        ShareEngine.login = { possible in
          var names = [CChar](repeating: 0, count: 4096)
          // The saved list, as another Laminar may have changed it. While it can't be read
          // the devices stay that were there.
          guard var now = session.onFile(Settings(), tries: 1) else { return nil }
          guard live_login_sync(&now, possible, &names, names.count) == 1 else { return [] }
          return (try? JSONDecoder().decode([String].self, from: Data(String(cString: names).utf8))) ?? []
        }
      }
    #endif
    if flags.contains("--remove-viewer") || flags.contains("--list-viewers") {
      if flags.contains("--remove-viewer") {
        _ = live_reports(session.handle, reportDirectory())
        var unknown = false
        let id = argument("--remove-viewer") ?? ""
        let removed = session.change { unknown = live_remove_viewer(&$0, id) != 1; return !unknown }
        live_removed(removed)
        guard removed else {
          if unknown { print("Expected a saved viewer ID from --list-viewers") }
          else { print("The device is not removed: the list of paired devices is locked or unreadable. Try again.") }
          exit(2)
        }
        ShareEngine.syncLogin()
      }
      var viewers = [CChar](repeating: 0, count: 8192)
      guard live_viewers(&session.settings, &viewers) == 1 else { exit(1) }
      print(String(cString: viewers), terminator: "")
      return
    }
    if flags.contains("--share"), !test, beside == nil {
      _ = live_reports(session.handle, reportDirectory())
      ShareEngine.onlyOne()
    }
    if automatic { live_show_code(session.handle) }
    guard !flags.contains("--report-dir") || argument("--report-dir") != nil else {
      print("--report-dir requires a directory")
      exit(2)
    }
    let name = Foundation.Host.current().localizedName ?? ProcessInfo.processInfo.hostName
    _ = live_set_computer(session.handle, name)
    var advertisement: Announcer?
    if beside == nil {
      // --lan: also this Mac's own Ethernet and Wi-Fi addresses, on any
      // network it joins; the same pairing code and lockout cover them.
      if flags.contains("--lan") { _ = live_listen_lan(session.handle, 1, nil) }
      if followsNetwork { _ = live_listen_tailnet(session.handle, 1) }
      if let kept, live_listen_kept(session.handle, kept) != 1 {
        print("--bind \(kept): not a private or Tailscale address")
        exit(2)
      }
      let port = live_lan_port(session.handle, address)
      if port > 0, !automatic, let id = session.discoveryID {
        advertisement = Announcer(name: name, port: port, id: id, bind: followsNetwork ? "" : bind,
                                  lan: flags.contains("--lan"))
      }
    }
    defer { advertisement?.stop() }
    let menu = HostMenu.shared
    let alone = automatic || beside != nil
    let removals = DispatchQueue(label: "Laminar.removals")
    if !alone {
      ShareEngine.syncLogin()
      menu.viewers = PairedDevice.list(session.settings)
      menu.remove = { id, only in
        // Not on this thread, which a viewer's input needs. The engine takes it from there: the
        // session's own thread ends that of a device that is gone.
        let base = session.settings
        removals.async {
          let done = session.changed(base) { (only ? live_remove_viewer_only(&$0, id) : live_remove_viewer(&$0, id)) == 1 }
          live_removed(done != nil)
          if done != nil { ShareEngine.syncLoginAside() }
          DispatchQueue.main.async {
            guard let done else {
              menu.error = T("Couldn’t remove the device. Try again.")
              return
            }
            session.take(done)
            menu.viewers = PairedDevice.list(session.settings)
          }
        }
      }
      menu.desk = live_desk(session.handle)
      // A viewer of a Mac that is only for watching can't let another in. A code typed here does.
      HostMenu.letIn = { added in
        guard control || live_added_by_code(added) else { return 0 }
        guard let base = DispatchQueue.main.sync(execute: { menu.allow ? session.settings : nil }) else { return 0 }
        var refused = false
        guard let done = session.changed(base, { refused = live_add_viewer(&$0, added) != 1; return !refused }) else {
          return refused ? 0 : -1
        }
        ShareEngine.syncLoginAside()
        DispatchQueue.main.sync {
          session.take(done)
          menu.viewers = PairedDevice.list(session.settings)
          menu.letIn(added)
        }
        return 1
      }
      menu.install(name: name,
                   audio: !flags.contains("--no-audio"))
      // The Laminar app's This Mac page reads and steers sharing through this.
      ShareEngine.start(menu, session.handle)
      // Started by the app's Share switch: ask for what sharing needs now, once,
      // rather than at the first viewer's connect. One question at a time: macOS
      // puts the second on top of the first. After the screen's it may start this
      // again, which then asks for control.
      if flags.contains("--share") {
        Task { @MainActor in
          if !CGPreflightScreenCaptureAccess() {
            _ = CGRequestScreenCaptureAccess()
            while !ShareEngine.screenAllowed() { try? await Task.sleep(for: .seconds(5)) }
            // Allowed, but macOS may tell only a new start of this program (the person
            // clicked "Later"). The launch agent starts it again at once.
            if !CGPreflightScreenCaptureAccess() { exit(0) }
          }
          // With the app open, its page asks when the person gets there.
          if control && !AXIsProcessTrusted() && !ShareEngine.appIsOpen { ControlAccess.request() }
        }
      }
    }
    if desktop && control && beside == nil { OneApp.register() }
    if desktop { Monitors.register(during: screen) }
    if beside != nil {
      let first = live_beside_serve(session.handle, &session.settings) { DispatchQueue.main.async { Host.leave(2) } }
      if first < 0 { exit(1) }
    } else if desktop && !desktopViewer {
      live_beside("--desktop\nmain\n--bind\n%at\n--beside\n%monitor\n--no-audio\n\(control ? "--control" : "--view-only")", nil)
    }
    live_pairing(session.handle, pairingPrompt, automatic ? 1 : 0)
    _ = live_reports(session.handle, reportDirectory())
    // SIGTERM (an install or restart): tell the viewer the host is restarting,
    // so it dials again at once instead of waiting out its timeout.
    signal(SIGTERM, SIG_IGN)
    let terminate = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
    terminate.setEventHandler { Host.leave(beside == nil ? 4 : 2) }
    terminate.resume()
    var sharedUntil = 0.0
    while true {
      if Host.quitting || beside.map({ !Monitors.has($0) }) == true { exit(0) }
      if desktop || mirrorTest {
        // The viewer's own size, or this Mac's screen if it asks for that. After
        // a failure only the screen is offered for a while.
        let own = mode == "virtual" && !mirrorTest && CACurrentMediaTime() > sharedUntil
        if own { try? screen.prepare() } else { await screen.end() }
        Monitors.refresh(during: screen)
        guard let native = CGDisplayCopyDisplayMode(CGMainDisplayID()) else {
          throw CocoaError(.featureUnsupported)
        }
        let real = screen.real ?? (native.pixelWidth, native.pixelHeight)
        let (w, h) = Monitors.streamed(real.0, real.1)
        // What this host was started for, also while it falls back.
        _ = live_screens(session.handle, mode == "virtual" ? 7 : 2)
        // Only a screen made for the viewer can be at 2x; this Mac's own stays as it is.
        _ = live_desktop_scale(session.handle, own ? 2 : 1)
        session.settings.phone_session = own ? 1 : 0
        session.settings.mirror = own ? 0 : 1
        session.settings.width = UInt32(w)
        session.settings.height = UInt32(h)
      }

      // Which kind of address, never the address itself.
      note("Listening", followsNetwork ? "automatic" : listenKind(bind))
      let mapPads = flags.contains("--gamepad-keys")
      let authorized = control && AXIsProcessTrusted()
      var pads = mapPads && authorized
      var inject = authorized
      #if FIXTURE
        pads = pads || flags.contains("--rumble-test")
        inject = inject || demo || scratch
      #endif
      var adapter = Adapter()
      if inject { adapter.inject = { MacIO.get($0).input($1) } }
      if pads {
        adapter.controller = { MacIO.get($0).controller($1) }
      } else if inject {
        adapter.playing = { false }  // no program gets the viewer's controller
      }
      if desktop {
        adapter.cursor = { MacIO.get($0).cursor($1) }
        adapter.locked = { macIsLocked(CGSessionCopyCurrentDictionary() as? [String: Any]) }
      }
      live_adapter(session.handle, adapter)
      _ = live_microphone(session.handle, MicFeed.device == nil || beside != nil ? 0 : 2)
      if inject && beside == nil { _ = live_recognizer(session.handle, nil) }
      #if FIXTURE
      // Never the owner's clipboard in a test.
      if let name = argument("--pasteboard") { _ = live_clipboard(session.handle, name) }
      #else
      if inject && beside == nil { _ = live_clipboard(session.handle, nil) }
      #endif
      // live_open can wait indefinitely. Give it a snapshot so the menu can revoke a
      // viewer immediately without accessing the worker's borrowed Settings or Live.
      let original = session.settings
      menu.state = .ready
      let (connected, result) = await Task.detached {
        var snapshot = original
        let ok = live_open(session.handle, address, "", "", "", &snapshot) > 0
        return (ok, snapshot)
      }.value
      if !session.path.isEmpty { print(session.path) }
      if !connected {
        // Back off on bind errors only. A rejected socket has already
        // closed and the next caller may be in the listener backlog.
        if live_listening(session.handle) == 0 {
          if beside != nil { exit(0) }  // nobody came
          menu.state = .unreachable
          try await Task.sleep(nanoseconds: 1_000_000_000)
        }
        continue
      }
      var accepted = result
      // A login key also needs saving. Only live_paired_now announces a device.
      let savePairings = live_new_pairing(session.handle)
      let new = PairedDevice.list(result).map(\.id).filter { live_paired_now(session.handle, $0) }
      // live_open waited with its own copy. What is saved counts: a viewer removed
      // meanwhile never connects, and one let in meanwhile stays.
      var ours = false
      let saved = alone || session.change { now in
        ours = live_settle_pairings(session.handle, &accepted, &now) == 1
          && live_pairings(session.handle, &accepted) == 1 && menu.accept(accepted, new: new)
        now = accepted
        return ours && savePairings
      }
      // A login key that can't be saved costs nothing: the next connect brings it again.
      let kept = live_saved(session.handle, alone || saved || ours && !savePairings)
      guard alone || ours, kept else {
        menu.refuse(session.onFile() ?? original)
        live_close(session.handle)
        continue
      }
      if !saved || alone { session.settings = accepted }
      if alone { _ = live_pairings(session.handle, &session.settings) }
      if savePairings && !alone { ShareEngine.syncLoginSoon() }
      let gameHz = live_game(session.handle, -1)
      let keepPlaying = live_speakers(session.handle, -1) == 1
      let ended = DispatchWorkItem {}
      // Why it ended here. The engine hears it once its own thread is done (closeSession).
      var endedHere: Int32?
      menu.endFor = { why in
        endedHere = why
        ended.cancel()
      }
      menu.end = { menu.endFor(2) }
      HostMenu.serving = true
      defer {
        HostMenu.serving = false
        menu.watching = nil
        menu.shareAudio = { _ in }
        menu.end = {}
        menu.endFor = { _ in }
      }
      // Drive negotiation while the display and capture stream are created.
      // Join the pump before making any other calls on the session.
      let negotiation = Task.detached(priority: .userInitiated) {
        negotiateDisplay(ended) { live_step(session.handle) }
      }
      defer { negotiation.cancel() }
      // Automated trials must never change the owner's audio settings.
      let restoreSpeakers = Speakers.start(keepPlaying: alone || keepPlaying)
      defer { restoreSpeakers?() }
      let once = flags.contains("--once")
      func closeSession() async {
        let why = endedHere
        await Task.detached(priority: .high) {
          if let why { _ = live_end(session.handle, why) }
          live_close(session.handle)
        }.value
        if !alone { _ = session.change { live_save_rate(session.handle, &$0) == 1 } }
      }
      func finishScreen() async {
        let wait = keepScreen(
          left: endedHere != nil ? 1 : live_left(session.handle), silent: live_silent_ms(session.handle), keep: UInt64(KEEP_MS))
        if !once && wait > 0 {
          if screen.active { note("Keeping the display for", wait, "ms") }
          screen.leave(after: Double(wait) / 1000)
        } else {
          await screen.end()
        }
      }
      func failedToStart(_ error: Error) async throws {
        negotiation.cancel()
        await negotiation.value
        if ended.isCancelled {
          // A display that really failed counts, also for a viewer that has gone.
          if !(error is CancellationError), desktop, session.settings.phone_session != 0 {
            sharedUntil = CACurrentMediaTime() + 600
          }
          await closeSession()
          await finishScreen()
          return
        }
        // Only a display failure switches to this Mac's own screen for ten minutes.
        guard desktop, session.settings.phone_session != 0 else { throw error }
        print("No display at the viewer's size, sharing this Mac's own screen instead", error)
        sharedUntil = CACurrentMediaTime() + 600
        _ = live_end(session.handle, 4)
        live_close(session.handle)
        await screen.end()
      }
      let arranged: (SCContentFilter, Target?, Float, CGDirectDisplayID?)
      do {
        arranged = try await arrange(session.settings, hz: Int(gameHz), session.handle, ended)
        guard !ended.isCancelled else { throw CancellationError() }
      } catch {
        try await failedToStart(error)
        if once && ended.isCancelled { return }
        continue
      }
      let (filter, xHeight, display) = (arranged.0, arranged.2, arranged.3)
      #if FIXTURE
        let destination = arranged.1
      #endif
      let awake = ProcessInfo.processInfo.beginActivity(
        options: [.userInitiated, .idleDisplaySleepDisabled], reason: "A viewer is connected") // English
      defer { ProcessInfo.processInfo.endActivity(awake) }
      let mark = SessionMark()
      defer { mark.end() }
      let config = SCStreamConfiguration()
      config.width = Int(session.settings.width)
      config.height = Int(session.settings.height)
      config.captureResolution = .best
      if desktop, session.settings.phone_session != 0, backing(session.settings) == 2 {
        // A 2x display has even sides. Leave out the odd one's extra pixel.
        config.sourceRect = CGRect(x: 0, y: 0, width: Double(config.width) / 2, height: Double(config.height) / 2)
      }
      // Throttling at the source refresh rate can add a refresh of latency.
      // A window can move between displays, so bound it by the fastest one.
      let hz: Int32 = gameHz > 0 ? gameHz : 60
      let refresh = NSScreen.screens.filter { display == nil || $0.displayID == display }
        .map(\.maximumFramesPerSecond).max()
      if let refresh, refresh > 0, refresh <= Int(hz) {
        config.minimumFrameInterval = .zero
      } else {
        config.minimumFrameInterval = CMTime(value: 1, timescale: hz)
      }
      config.pixelFormat = kCVPixelFormatType_32BGRA
      config.showsCursor = false
      config.ignoreShadowsSingleWindow = true
      config.ignoreGlobalClipSingleWindow = true
      config.includeChildWindows = false
      let sink = Sink()
      sink.ahead = Ahead(config.width, config.height)
      // Two more for the picture a new one is compared with while it is taken.
      config.queueDepth = sink.ahead == nil ? 3 : 5
      let audio = HostAudio()
      audio.share(menu.audio && !flags.contains("--no-audio"))
      menu.shareAudio = audio.share
      audio.configure(config)
      let stream = SCStream(filter: filter, configuration: config, delegate: sink)
      do {
        try stream.addStreamOutput(
          sink, type: .screen, sampleHandlerQueue: DispatchQueue(label: "capture", qos: .userInteractive))
        try audio.attach(stream, filter)
        guard !ended.isCancelled else { throw CancellationError() }
        try await stream.startCapture()
      } catch {
        await audio.stop()
        try await failedToStart(error)
        if once && ended.isCancelled { return }
        continue
      }
      negotiation.cancel()
      await negotiation.value
      if ended.isCancelled {
        await closeSession()
        await audio.stop()
        try? await stream.stopCapture()
        await finishScreen()
        if once { return }
        continue
      }
      #if FIXTURE
        if mirrorTest, let path = argument("--quality") {
          guard live_quality(session.handle, path) > 0 else { exit(2) }
        }
        if demo, let path = argument("--record") {
          guard live_record(session.handle, path, session.settings.scale) > 0 else { exit(2) }
        }
      #endif

      let controller: DesktopInput?
      var plain: (() -> Void)?
      if authorized, let display, AXIsProcessTrusted() {
        controller = DesktopInput(
          CGDisplayBounds(display), cursor: CGEvent(source: nil)?.location ?? .zero
        ) {
          #if FIXTURE
            guard inputAllowed($0) else { return }
          #endif
          $0.post(tap: .cgSessionEventTap)
        }
        plain = KeyFilter.start()
        if plain == nil { NSLog("Key filter: refused by macOS") }
      } else {
        controller = nil
      }
      let width = config.width, height = config.height
      let ownSize = desktop && session.settings.phone_session != 0
      await Task.detached(priority: .high) {
        var indicator: ControlIndicator?
        #if FIXTURE
          var focus: CGPoint?
          var focusAt = 0.0
        #endif
        #if FIXTURE
          var meterAt = 0.0
          var testPulse = flags.contains("--relay-test") && flags.contains("--rumble-test")
        #endif
        #if FIXTURE
          var probe = demo && flags.contains("--relay-test") && flags.contains("--reading-test")
        #endif
        let io = MacIO()
        io.running = { !ended.isCancelled && sink.failure.error == nil }
        io.ready = {
          if let controller {
            indicator = DispatchQueue.main.sync {
              guard let panel = ControlIndicator() else { return nil }
              ControlExit.active = controller
              return panel
            }
          }
          #if FIXTURE
            if let seconds = comparison {
              Task { @MainActor in
                do {
                  try await pages!.compare(seconds: seconds)
                } catch {
                  print("Comparison failed", error)
                  exit(1)
                }
              }
            }
            if demo { let epoch = CACurrentMediaTime(); DispatchQueue.main.async { pages?.play(from: epoch) } }
          #endif
          return indicator != nil
        }
        io.controller = { pad in
          #if FIXTURE
            if testPulse && pad.caps & 4 != 0 {
              testPulse = false
              _ = live_rumble(session.handle, pad.index, 128, 60)
            }
          #endif
          if mapPads, let controller, let display, indicator != nil {
            let sample = pad
            DispatchQueue.main.sync {
              guard AXIsProcessTrusted(), CGDisplayIsActive(display) != 0,
                CGDisplayBounds(display) == controller.bounds
              else {
                controller.finish()
                return
              }
              controller.gamepad(sample)
            }
          }
        }
        io.cursor = { position in
          if let display {
            DispatchQueue.main.sync { reportCursor(display, session, position: position) }
          }
        }
        // The monitor never touches Live. Consume interface changes on
        // the same serial worker as capture and the socket pacer.
        let monitor = NWPathMonitor()
        let path = OSAllocatedUnfairLock(initialState: [Int]())
        monitor.pathUpdateHandler = { update in
          let ids = update.availableInterfaces.filter { update.usesInterfaceType($0.type) }
            .map { $0.index }.sorted()
          path.withLock { $0 = ids }
        }
        monitor.start(queue: DispatchQueue(label: "laminar.path"))
        var lastPath = [Int]()
        var linked = true
        var sampleTime = 0.0, megabits = 0.0
        io.service = { elapsed in
          mark.refresh()
          let ids = path.withLock { $0 }
          // The host's own link, so a drop it explains is not counted against the stream.
          if ids.isEmpty == linked {
            linked = !ids.isEmpty
            live_event(session.handle, linked ? 4 : 3)
          }
          if !ids.isEmpty && ids != lastPath {
            if !lastPath.isEmpty { live_path_changed(session.handle) }
            lastPath = ids
          }
          if !alone, elapsed >= sampleTime {
            let total = Double(live_outbound(session.handle)) * 8e-6
            let rate = sampleTime == 0 ? "" : " · " + T("\(decimals((total - megabits) / (elapsed - sampleTime + 1), 1)) Mb/s")
            sampleTime = elapsed + 1
            megabits = total
            DispatchQueue.main.async {
              menu.state = .streaming
              menu.stats = "\(height)p · " + T("\(hz) fps") + rate
            }
          }
          #if FIXTURE
            if comparison != nil && elapsed >= meterAt {
              print("outbound,\(CACurrentMediaTime()),\(live_outbound(session.handle))")
              meterAt = elapsed + 0.25
            }
          #endif
          audio.pump(session.handle)
          if sink.stuck(elapsed, stream), ownSize {
            _ = live_end(session.handle, 4)  // the viewer dials again
            sink.failure.record(CocoaError(.featureUnsupported))
          }
          #if EMULATE
            let scene =
              CACurrentMediaTime() - epoch5 >= (flags.contains("--idle-minute") ? 49 : 37) ? 5 : 1
          #elseif FIXTURE
            let scene = demo ? Pages.scene(elapsed) : scratch ? 6 : 0
          #else
            let scene = 0
          #endif
          live_font(session.handle, scene >= 4 && scene <= 5 ? 0 : xHeight)
          // Release CoreVideo and recorder temporaries before ScreenCaptureKit
          // needs another surface from its bounded pool.
          autoreleasepool { sink.deliver(session, UInt32(scene), width, height) }
          #if FIXTURE
            if scratch && elapsed >= focusAt {
              focusAt = elapsed + 0.05
              let p = DispatchQueue.main.sync { editor!.caret() }
              if p != focus {
                _ = live_focus(session.handle, Float(p.x), Float(p.y))
                focus = p
                if flags.contains("--verify-input") { print("Focus", p) }
              }
            }
            // A separate local control isolates repaint latency when
            // the reverse path cannot deliver the simulator gesture.
            if probe && elapsed >= 11.0, let destination {
              probe = false
              DispatchQueue.main.sync {
                let move = Action(
                  kind: 1, x: 0, y: 8, phase: 0, momentum: 0, key: 0, modifiers: 0, input_seq: 0)
                if destination.apply(move) {
                  print("Local reading probe")
                  live_injected(session.handle)
                  let p = destination.normalized
                  _ = live_pointer(session.handle, Float(p.x), Float(p.y))
                }
              }
            }
          #endif
        }
        io.input = { event in
          var applied = false
          #if FIXTURE
            // Counted where it arrives, before any focus check or injection.
            if flags.contains("--verify-input") && event.kind == 4 { print("Key received") }
          #endif
          #if EMULATE
            DispatchQueue.main.sync { Workload.shared.input(event, session) }
          #endif
          // The core takes the pointer's place only on this thread while an input goes in.
          var pointer: CGPoint?
          if let controller, let display, indicator != nil {
            DispatchQueue.main.sync {
              guard event.kind == TYPED || AXIsProcessTrusted() && CGDisplayIsActive(display) != 0
                && CGDisplayBounds(display) == controller.bounds
              else { return }
              guard controller.apply(event) else { return }
              if event.kind == 1 || event.kind == 8 { pointer = controller.normalized }
              applied = true
            }
          }
          #if FIXTURE
            if let destination {
              DispatchQueue.main.sync {
                if destination.apply(event) {
                  applied = true
                  if event.kind == 1 || event.kind == 2 { pointer = destination.normalized }
                }
              }
            }
          #endif
          if let p = pointer { _ = live_pointer(session.handle, Float(p.x), Float(p.y)) }
          return applied
        }
        io.run(session.handle)
        monitor.cancel()
        if let indicator {
          DispatchQueue.main.sync {
            controller?.finish()
            ControlExit.active = nil
            indicator.hide()
          }
        }
        plain?()  // after the keys that were still held are up
      }.value
      await closeSession()
      #if FIXTURE
        pages?.playback?.invalidate()
      #endif
      do {
        await audio.stop()
        // Next time this Mac's own screen, as when there is no display at all.
        if ownSize, !sink.seen { sharedUntil = CACurrentMediaTime() + 600 }
        // The system may already have stopped the stream (display change).
        if sink.failure.error != nil { live_event(session.handle, 2) }
        try? await stream.stopCapture()
        if let error = sink.failure.error { throw error }
      } catch {
        guard !flags.contains("--once") else { throw error }
        print("Desktop capture interrupted, listening for reconnect", error)
      }
      #if FIXTURE
        if mirrorTest || (demo && argument("--display") != nil) { owned?.orderOut(nil) }
        if flags.contains("--verify-input"), let pages {
          print(
            "Page received",
            try await pages.web.evaluateJavaScript("window.observed.join(',')") as Any)
        }
      #endif
      await finishScreen()
      if once { return }
    }
  }
}

/// DNS-SD on only the interfaces the host listens on: the --bind address's,
/// and with --lan each of this Mac's own Ethernet and Wi-Fi addresses the
/// core listens on. NetService announced on every interface, so a network
/// the host wasn't listening on heard about it. Rechecked every 10 seconds.
final class Announcer {
  private let name: String, port: UInt16, txt: [UInt8], bind: String, lan: Bool
  private var live: [UInt32: DNSServiceRef] = [:]
  private var timer: DispatchSourceTimer?

  init(name: String, port: Int32, id: String, bind: String, lan: Bool) {
    self.name = name
    self.port = UInt16(port)
    let pair = Array("id=\(id)".utf8)
    txt = [UInt8(pair.count)] + pair
    self.bind = String(bind.split(separator: ":").first ?? "")
    self.lan = lan
    update()
    guard lan else { return }
    let t = DispatchSource.makeTimerSource(queue: .main)
    t.schedule(deadline: .now() + 10, repeating: 10)
    t.setEventHandler { [weak self] in self?.update() }
    t.resume()
    timer = t
  }

  /// Interface indexes owning these IPv4 addresses.
  private static func interfaces(of addresses: Set<String>) -> Set<UInt32> {
    var found = Set<UInt32>()
    var list: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&list) == 0, let first = list else { return found }
    defer { freeifaddrs(list) }
    for entry in sequence(first: first, next: { $0.pointee.ifa_next }) {
      guard let sa = entry.pointee.ifa_addr, sa.pointee.sa_family == UInt8(AF_INET) else { continue }
      var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
      guard getnameinfo(sa, socklen_t(sa.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0
      else { continue }
      if addresses.contains(String(cString: host)) {
        found.insert(if_nametoindex(entry.pointee.ifa_name))
      }
    }
    return found
  }

  private func wanted() -> Set<UInt32> {
    var addresses: Set<String> = bind.isEmpty ? [] : [bind]
    if lan {
      var text = [CChar](repeating: 0, count: 1024)
      if live_lan_addresses(nil, &text, text.count) > 0 {
        addresses.formUnion(String(cString: text).split(separator: ",").map(String.init))
      }
    }
    return Self.interfaces(of: addresses).subtracting([0])
  }

  private func update() {
    let want = wanted()
    for (index, ref) in live where !want.contains(index) {
      DNSServiceRefDeallocate(ref)
      live[index] = nil
    }
    for index in want where live[index] == nil {
      var ref: DNSServiceRef?
      let status = DNSServiceRegister(&ref, 0, index, name, "_laminar._tcp", nil, nil,
                                      port.bigEndian, UInt16(txt.count), txt, nil, nil)
      guard status == kDNSServiceErr_NoError, let ref else {
        print("DNS-SD registration error \(status)")
        continue
      }
      DNSServiceSetDispatchQueue(ref, .main)
      live[index] = ref
    }
  }

  func stop() {
    timer?.cancel()
    for ref in live.values { DNSServiceRefDeallocate(ref) }
    live = [:]
  }
}

/// A detail line: to the capped log beside the session logs, not the
/// console (diag.rs). The console keeps the start, a viewer coming and
/// going, and errors.
func note(_ items: Any...) {
  live_note(items.map { "\($0)" }.joined(separator: " "))
}
