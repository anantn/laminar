import AVFoundation
import SwiftUI

// A paired phone lets a new device use its computers: scan the device's QR
// code in here, look at its name, tap Allow (docs/pairing.md). Only this
// camera page starts it, never a link from outside the app.

/// One new device, from its scanned code to the answer of every computer.
@MainActor final class Letting: ObservableObject {
  struct Row: Identifiable, Equatable {
    enum Answer: Equatable { case waiting, asking, added, failed(String) }
    let computer: Computer
    var on = true
    var answer = Answer.waiting
    var id: String { computer.id }
    static func == (a: Self, b: Self) -> Bool { a.id == b.id && a.on == b.on && a.answer == b.answer }
  }
  enum Stage: Equatable { case scanning, reaching, asking, adding, done }
  @Published var stage = Stage.scanning
  @Published var device = ""
  @Published var problem = ""
  @Published var rows: [Row]

  /// Closed once the last thread that uses it is done.
  private final class Held: @unchecked Sendable {
    let vouch: OpaquePointer
    init(_ v: OpaquePointer) { vouch = v }
    deinit { live_vouch_close(vouch) }
  }
  private var held: Held?

  init(_ computers: [Computer]) {
    rows = computers.filter { $0.paired && $0.rendezvous.isEmpty }.map { Row(computer: $0) }
  }

  func read(_ text: String) {
    guard stage == .scanning else { return }
    guard text.hasPrefix("LAMINAR:") else { problem = T("That isn’t a Laminar pairing code."); return }
    stage = .reaching
    problem = ""
    let own = viewerName
    Task {
      let (vouch, said) = await Task.detached { () -> (Held?, String) in
        var out = [CChar](repeating: 0, count: 512)
        let v = live_vouch(text, own, &out, out.count)
        return (v.map(Held.init), String(cString: out))
      }.value
      guard stage == .reaching else { return }
      guard let vouch else { problem = said; stage = .scanning; return }
      held = vouch
      device = said
      stage = .asking
    }
  }
  func allow() {
    guard stage == .asking, let held else { return }
    stage = .adding
    for i in rows.indices where rows[i].on { rows[i].answer = .asking }
    let asked = rows.filter(\.on).map(\.computer)
    Task {
      await withTaskGroup(of: (String, Row.Answer).self) { group in
        for computer in asked {
          group.addTask { (computer.id, await Self.add(computer, held)) }
        }
        for await (id, answer) in group {
          if let i = rows.firstIndex(where: { $0.id == id }) { rows[i].answer = answer }
        }
      }
      let any = rows.contains { $0.answer == .added }
      let took = await Task.detached { live_vouch_finish(held.vouch) == 1 }.value
      if any && !took { problem = T("Couldn’t confirm pairing with \(device). Check it, or scan its code again.") }
      self.held = nil
      stage = .done
    }
  }
  func stop() {
    held = nil
    if stage != .done { stage = .scanning }
  }
  /// On a thread of its own: live_vouch_add blocks for up to ten seconds.
  private nonisolated static func add(_ computer: Computer, _ held: Held) async -> Row.Answer {
    await withCheckedContinuation { done in
      Thread.detachNewThread {
        done.resume(returning: {
          guard var saved = Session.saved(computer.id) else { return .failed(T("Couldn’t read this device’s pairing. Reopen Laminar and try again.")) }
          let ways = ([computer.route] + computer.candidates).filter { !$0.isEmpty }.map(Computer.endpoint)
          guard let at = ways.first(where: { live_reachable($0) == 1 }) else { return .failed(T("Can’t reach this computer.")) }
          var out = [CChar](repeating: 0, count: 512)
          let name = computer.name.isEmpty ? computer.title : computer.name
          return live_vouch_add(held.vouch, &saved, at, name, &out, out.count) == 1 ? .added : .failed(String(cString: out))
        }())
      }
    }
  }
}

struct ScanPage: View {
  @StateObject var letting: Letting
  @Environment(\.dismiss) private var dismiss
  @State private var camera = AVCaptureDevice.authorizationStatus(for: .video)

  var body: some View {
    NavigationStack {
      Group {
        switch letting.stage {
        case .scanning, .reaching: scanner
        case .asking, .adding, .done: ask
        }
      }
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        if letting.stage != .done { ToolbarItem(placement: .cancellationAction) { Button(T("Cancel")) { dismiss() } } }
      }
    }
    .onDisappear { letting.stop() }
    #if FIXTURE
    .task {
      if let text = argument("--scan") { letting.read(text) }
      if argument("--computers-preview") == "scan-ask" { (letting.device, letting.stage) = ("Sam’s Apple TV", .asking) }
      if argument("--computers-preview") == "scan-done" {
        for i in letting.rows.indices { letting.rows[i].answer = i == 0 ? .added : .failed(T("Can’t reach this computer.")) }
        (letting.device, letting.stage) = ("Sam’s Apple TV", .done)
      }
    }
    #endif
  }

  private var scanner: some View {
    VStack(spacing: 20) {
      if letting.rows.isEmpty {
        ContentUnavailableView(T("No computers yet"), systemImage: "qrcode.viewfinder",
          description: Text(T("Pair this device with a computer first.")))
      } else if camera == .denied || camera == .restricted {
        ContentUnavailableView {
          Label(T("Laminar can’t use the camera"), systemImage: "camera")
        } description: { Text(T("Allow camera access in Settings to scan the code.")) } actions: {
          Button(T("Open Settings")) { UIApplication.shared.open(URL(string: UIApplication.openSettingsURLString)!) }
        }
      } else {
        Group {
          if camera == .authorized { Camera { letting.read($0) } } else { Color.black }
        }
        .aspectRatio(1, contentMode: .fit).frame(maxWidth: 420)
        .clipShape(RoundedRectangle(cornerRadius: 24))
        .overlay { if letting.stage == .reaching { ProgressView().controlSize(.large).padding(24).background(.regularMaterial, in: Circle()) } }
        if letting.stage == .reaching { Text(T("Connecting to the new device…")).foregroundStyle(.secondary) }
        Text(letting.problem.isEmpty ? " " : letting.problem).font(.callout).foregroundStyle(Color.lostText)
          .multilineTextAlignment(.center)
      }
    }.padding(20).navigationTitle(T("Scan a new device’s code"))
      .task { if camera == .notDetermined { camera = await AVCaptureDevice.requestAccess(for: .video) ? .authorized : .denied } }
  }

  private var ask: some View {
    List {
      Section {
        ForEach($letting.rows) { $row in
          if letting.stage == .asking {
            Toggle(row.computer.title, isOn: $row.on)
          } else if row.on {
            LabeledContent {
              switch row.answer {
              case .added: Image(systemName: "checkmark").foregroundStyle(Color.live).accessibilityLabel(T("Added"))
              case .failed: Image(systemName: "xmark").foregroundStyle(Color.lostText).accessibilityLabel(T("Not added"))
              default: ProgressView()
              }
            } label: {
              Text(row.computer.title)
              if case .failed(let why) = row.answer { Text(why) }
            }
          }
        }
      } header: {
        VStack(spacing: 6) {
          Text(title).font(.title2.weight(.semibold)).foregroundStyle(.primary)
          if !letting.problem.isEmpty { Text(letting.problem).font(.callout).foregroundStyle(Color.lostText) }
        }.multilineTextAlignment(.center).frame(maxWidth: .infinity).padding(.vertical, 20).textCase(nil)
      } footer: {
        if letting.stage == .asking { Text(T("Only allow a device you have in front of you.")) }
      }
    }
    .safeAreaInset(edge: .bottom) {
      Button {
        if letting.stage == .done { dismiss() } else { letting.allow() }
      } label: {
        Text(letting.stage == .done ? T("Done") : letting.stage == .adding ? T("Adding…") : T("Allow")).frame(maxWidth: .infinity)
      }
      .buttonStyle(.borderedProminent).controlSize(.large).padding(20)
      .disabled(letting.stage == .adding || (letting.stage == .asking && !letting.rows.contains(where: \.on)))
    }
  }
  private var title: String {
    guard letting.stage == .done else { return T("Allow \(letting.device)?") }
    let n = letting.rows.filter { $0.answer == .added }.count
    return n == 0 ? T("\(letting.device) wasn’t added") : N(n, "\(letting.device) can use 1 computer", "\(letting.device) can use \(n) computers")
  }
}

/// The back camera, reading QR codes only.
private struct Camera: UIViewRepresentable {
  let found: (String) -> Void
  final class Preview: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
  }
  final class Reader: NSObject, AVCaptureMetadataOutputObjectsDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    let queue = DispatchQueue(label: "laminar.scan")
    let found: (String) -> Void
    private var last = "", at = Date.distantPast
    init(_ found: @escaping (String) -> Void) {
      self.found = found
      super.init()
      queue.async { [self] in
        guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera),
              session.canAddInput(input) else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        if output.availableMetadataObjectTypes.contains(.qr) { output.metadataObjectTypes = [.qr] }
        session.startRunning()
      }
    }
    func stop() { queue.async { [session] in session.stopRunning() } }
    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
      guard let text = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue else { return }
      // The same picture over and over: once every three seconds is enough.
      guard text != last || Date().timeIntervalSince(at) > 3 else { return }
      (last, at) = (text, Date())
      found(text)
    }
  }
  func makeCoordinator() -> Reader { Reader(found) }
  func makeUIView(context: Context) -> Preview {
    let view = Preview()
    let layer = view.layer as! AVCaptureVideoPreviewLayer
    layer.session = context.coordinator.session
    layer.videoGravity = .resizeAspectFill
    return view
  }
  func updateUIView(_ view: Preview, context: Context) {}
  static func dismantleUIView(_ view: Preview, coordinator: Reader) { coordinator.stop() }
}
