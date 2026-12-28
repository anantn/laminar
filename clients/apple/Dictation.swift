import Combine
import SwiftUI

// Speech goes to the host, which recognizes it and types the words. This side
// only opens the microphone and shows what the host heard. The core keeps
// speech, keys and clicks in order. See docs/dictation.md.
@MainActor final class Dictation: ObservableObject {
  // The connected computer has dictation turned on.
  @Published private(set) var ready = false
  /// Pictures of the controls without a computer show dictation as ready.
  func previewReady() { ready = true }
  @Published private(set) var on = false
  // False while asking for the microphone. Then every word counts, even while
  // the host still loads the recognizer: it keeps the sound until it can.
  @Published private(set) var listening = false
  /// The host loads the recognizer and says when it listens.
  @Published private(set) var loading = false
  // Heard but not typed yet, so a correction is seen, never sent.
  @Published private(set) var caption = ""
  nonisolated let notice = PassthroughSubject<String, Never>()
  private let audio: ClientAudio
  // Whether the person sees the stream. The microphone prompt covers it too, so
  // dictation that is ready behind one waits a moment for it to go. Nothing is
  // heard meanwhile, and nothing is ever typed unseen.
  var seen = true {
    didSet {
      if !seen { if listening { stop() } }
      else if waiting { waiting = false; audio.dictate(true) }
    }
  }
  private var waiting = false, waits = 0

  nonisolated init(_ audio: ClientAudio) {
    self.audio = audio
    audio.dictation = { [weak self] state, text in
      MainActor.assumeIsolated { self?.heard(state, text) }
    }
  }
  func toggle() { if on { stop() } else { start() } }
  func start() {
    guard ready, !on else { return }
    (on, listening, caption) = (true, false, "")
    audio.dictate(true)
  }
  // The host still types what was said before this.
  func stop(_ why: String = "") {
    guard on else { return }
    (on, listening, waiting, caption) = (false, false, false, "")
    audio.dictate(false)
    if !why.isEmpty { notice.send(why) }
  }
  /// Escape ends it. That press stays here, also while it is held down.
  private var escaped = false
  func escape(again: Bool = false) -> Bool {
    if !again { escaped = on; stop() }
    return escaped
  }
  private func heard(_ state: ClientAudio.Heard, _ text: String) {
    switch state {
    case .offered: ready = true
    case .withdrawn: ready = false; stop()
    case .preparing, .listening:
      guard on, !waiting else { return }
      if seen { (listening, loading, caption) = (true, state == .preparing, text) } else { wait() }
    // It can also fail after the person stopped, before it typed their words.
    case .off: if on { stop(text) } else if !text.isEmpty { notice.send(text) }
    }
  }
  private func wait() {
    waiting = true
    waits += 1
    let this = waits
    audio.dictate(false)
    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak self] in
      if let self, waiting, waits == this { stop(T("Dictation stopped: Laminar isn’t the active app")) }
    }
  }
  #if UI_TEST || FIXTURE || AUDIO_TEST
  func offer() { ready = true }
  func previewLoading() { (ready, on, listening, loading) = (true, true, true, true) }
  func preview(_ words: String) { (ready, on, listening, caption) = (true, true, true, words) }
  #endif
}

// Shows its content only while the host offers dictation.
/// The strip's Dictate button: always there, dimmed when not offered.
struct DictateSegment<Content: View>: View {
  @ObservedObject var dictation: Dictation
  @ViewBuilder let content: (_ on: Bool) -> Content
  var body: some View { content(dictation.on).opacity(dictation.ready ? 1 : 0.4) }
}

struct IfDictation<Content: View>: View {
  @ObservedObject var dictation: Dictation
  @ViewBuilder let content: (_ on: Bool) -> Content
  var body: some View { if dictation.ready { content(dictation.on) } }
}

struct DictationCaption: View {
  @ObservedObject var dictation: Dictation
  var width: CGFloat = 460
  var body: some View {
    if dictation.on {
      HStack(spacing: 10) {
        Image(systemName: "waveform").symbolEffect(.variableColor.iterative, options: .repeating)
          .foregroundStyle(Color.flow)
        Text(!dictation.listening || dictation.loading ? T("Getting ready…") : dictation.caption.isEmpty ? T("Listening…") : dictation.caption)
          .lineLimit(1).truncationMode(.head).frame(maxWidth: width, alignment: .leading)
          .fixedSize(horizontal: true, vertical: false)
        Button { dictation.stop() } label: { Image(systemName: "xmark.circle.fill").imageScale(.large) }
          .buttonStyle(.plain).help(T("Stop dictation (Esc)")).accessibilityLabel(T("Stop dictation"))
      }
      .font(.callout.weight(.medium)).padding(.horizontal, 16).padding(.vertical, 9)
      .glassEffect(.regular, in: Capsule()).environment(\.colorScheme, .dark)
      .accessibilityElement(children: .contain)
    }
  }
}
