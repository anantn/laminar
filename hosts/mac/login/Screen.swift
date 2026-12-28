import ScreenCaptureKit
import IOKit.pwr_mgt

private struct Mode: Equatable {
    let id: CGDirectDisplayID
    let number: Int32
    let points: CGSize
    let width: Int
    let height: Int

    init?() {
        id = CGMainDisplayID()
        guard let mode = CGDisplayCopyDisplayMode(id), CGDisplayIsAsleep(id) == 0 else { return nil }
        number = mode.ioDisplayModeID
        points = CGDisplayBounds(id).size
        guard mode.pixelWidth > 0, mode.pixelHeight > 0, points.width > 0, points.height > 0 else { return nil }
        width = min(mode.pixelWidth, 2560)
        height = max(1, Int((Double(mode.pixelHeight) * Double(width) / Double(mode.pixelWidth)).rounded()))
        if height > 16384 || width * height > 40_000_000 { return nil }
    }
}

// The streams and their callbacks live on the main queue. A callback from a
// stopped stream can't put a picture into the one that replaced it.
private final class Screen: NSObject, SCStreamOutput, SCStreamDelegate {
    static var current: Screen?
    static var sequence: UInt64 = 0
    static var watching = false
    static var awake = IOPMAssertionID()
    static var activity = IOPMAssertionID()
    let mode: Mode
    let number: UInt64
    let began = ContinuousClock.now
    var stream: SCStream?
    var latest: CVPixelBuffer?
    var seen = false
    var ended = false

    init(_ mode: Mode) {
        self.mode = mode
        Screen.sequence += 1
        number = Screen.sequence
    }

    func stop() {
        ended = true
        latest = nil
        stream?.stopCapture(completionHandler: nil)
        stream = nil
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async {
            if stream === self.stream {
                note("ScreenCaptureKit stopped")
                // Give a failed start the same seven seconds before retrying.
                self.stream = nil
                self.ended = self.seen
            }
        }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard stream === self.stream, !ended,
              let info = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              info.first?[.status] as? Int == SCFrameStatus.complete.rawValue, let image = sample.imageBuffer else { return }
        guard CVPixelBufferGetWidth(image) == mode.width, CVPixelBufferGetHeight(image) == mode.height,
              CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_32BGRA, console() == 0 else {
            ended = true
            return
        }
        latest = image
    }

    @MainActor func start() async {
        do {
            let content = try await SCShareableContent.current
            guard !ended, console() == 0,
                  let display = content.displays.first(where: { $0.displayID == mode.id }) else { return }
            let config = SCStreamConfiguration()
            config.width = mode.width
            config.height = mode.height
            config.pixelFormat = kCVPixelFormatType_32BGRA
            config.minimumFrameInterval = CMTime(value: 1, timescale: 10)
            config.showsCursor = true
            let filter = SCContentFilter(display: display, excludingWindows: [])
            let capture = SCStream(filter: filter, configuration: config, delegate: self)
            stream = capture
            try capture.addStreamOutput(self, type: .screen, sampleHandlerQueue: .main)
            try await capture.startCapture()
            if ended { try? await capture.stopCapture() }
        } catch {
            note("ScreenCaptureKit couldn't start")
        }
    }

    func give(_ picture: UnsafeMutableRawPointer) {
        guard let image = latest, CVPixelBufferLockBaseAddress(image, .readOnly) == kCVReturnSuccess else { return }
        defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(image) else { return }
        login_pixels(picture, base.assumingMemoryBound(to: UInt8.self), Int32(CVPixelBufferGetBytesPerRow(image)),
                     Int32(mode.width), Int32(mode.height), mode.points.width, mode.points.height)
        latest = nil
        seen = true
    }
}

@_cdecl("login_watch")
func watch(_ on: Bool) {
    DispatchQueue.main.sync {
        Screen.watching = on
        if on {
            let why = "Laminar login" as CFString
            if IOPMAssertionDeclareUserActivity(why, kIOPMUserActiveLocal, &Screen.activity) != kIOReturnSuccess {
                note("The display couldn't be woken")
            }
            if IOPMAssertionCreateWithName(kIOPMAssertionTypeNoDisplaySleep as CFString,
                                           IOPMAssertionLevel(kIOPMAssertionLevelOn), why, &Screen.awake) != kIOReturnSuccess {
                note("The display couldn't be kept awake")
            }
        } else {
            Screen.current?.stop()
            Screen.current = nil
            for id in [Screen.awake, Screen.activity] where id != 0 { IOPMAssertionRelease(id) }
            Screen.awake = 0
            Screen.activity = 0
        }
    }
}

func current(_ number: UInt64) -> Bool {
    guard let screen = Screen.current, !screen.ended, screen.seen, screen.number == number,
          screen.mode == Mode(), console() == 0 else { return false }
    return true
}

@_cdecl("login_screen")
func screen(_ picture: UnsafeMutableRawPointer?) -> UInt64 {
    DispatchQueue.main.sync {
        guard Screen.watching, console() == 0 else { return 0 }
        let mode = Mode()
        if let old = Screen.current, old.ended || mode != old.mode || (!old.seen && old.began.duration(to: .now) > .seconds(7)) {
            old.stop()
            Screen.current = nil
        }
        guard let mode else { return 0 }
        guard let screen = Screen.current else {
            let new = Screen(mode)
            Screen.current = new
            Task { @MainActor in await new.start() }
            return 0
        }
        if let picture { screen.give(picture) }
        return screen.seen ? screen.number : 0
    }
}
