// Windowless. AUDIO_TEST substitutes queues for the microphone and speakers.
#if SESSIONS_TEST && AUDIO_TEST
import Combine
import Foundation

@main enum SessionsTests {
  @MainActor static func main() async throws {
    let sessions = Sessions()
    let a = sessions.link("a"), b = sessions.link("b"), c = sessions.link("c")
    sessions.idle.selectRate(60)
    precondition(a.gameHz == 60 && sessions.link("d").gameHz == 60)
    precondition(a === sessions.link("a") && a !== b && b !== sessions.idle)
    precondition(a.clipboardWindow != 0 && b.clipboardWindow != 0 && a.clipboardWindow != b.clipboardWindow)
    let root = URL.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    let files = FileManager.default
    defer { try? files.removeItem(at: root) }
    let rows = FrameRows.folder("a", "main", root: root)
    let second = FrameRows.folder("a", "second", root: root)
    let other = FrameRows.folder("b", "main", root: root)
    precondition(rows != second && rows != other && rows.deletingLastPathComponent().path == root.appendingPathComponent("rows").path)
    for folder in [rows, second, other] {
      try files.createDirectory(at: folder, withIntermediateDirectories: true)
      for name in ["frames.csv", ".frame-ranges.json"] { try Data().write(to: folder.appendingPathComponent(name)) }
    }
    FrameRows.remove("a", root: root)
    precondition(!files.fileExists(atPath: rows.path) && !files.fileExists(atPath: second.path) && files.fileExists(atPath: other.path))
    let monitor = Computer.Monitor(id: "main", name: "Display")
    precondition(BesideWindow(computer: "a", monitor: monitor) != BesideWindow(computer: "b", monitor: monitor))
    let idle = sessions.idle
    sessions.pair(Computer(id: "new", address: "new"), saved: false)
    precondition(sessions.link("new") === idle && sessions.idle.gameHz == 60)
    precondition(sessions.idle.clipboardWindow != idle.clipboardWindow)
    sessions.pair(Computer(id: "queued", address: "queued"), saved: false)
    precondition(sessions.pairing?.id == "new")
    sessions.closedPair(idle)
    precondition(sessions.existing("new") == nil)
    let queued = sessions.link("queued")
    precondition(sessions.pairing?.id == "queued" && queued.clipboardWindow != idle.clipboardWindow)
    sessions.closedPair(queued)
    let old = Computer(id: "saved", address: "one", pinID: "pin")
    let number = sessions.link(old.id).clipboardWindow
    var edit = old
    edit.nickname = "One"
    sessions.edited(old, to: edit)
    precondition(sessions.link(old.id).clipboardWindow == number)
    edit.address = "two"
    sessions.edited(old, to: edit)
    let changed = sessions.link(old.id)
    precondition(changed.clipboardWindow != number)
    sessions.pair(edit)
    precondition(sessions.link(old.id).clipboardWindow != changed.clipboardWindow)
    sessions.closedPair(sessions.link(old.id))
    precondition(a.beginDial(newCode))
    a.shownCode = "4827"
    precondition(b.beginDial("") && !b.beginDial(newCode))
    b.finishedPairing(1)
    precondition(Link.pairingBusy && a.shownCode == "4827")
    a.finishedPairing(1)
    precondition(b.beginDial(newCode))
    b.finishedPairing(0)
    precondition(Link.pairingBusy)
    b.finishedPairing(1)
    precondition(!Link.pairingBusy)

    // The result can reach the main thread on either side of resume.
    func asking() -> Link {
      let link = Link()
      link.desired = true
      link.code = newCode
      link.shownCode = "4827"
      link.suspend()
      return link
    }
    let waiting = asking()
    waiting.resume(wasShowing: false)
    precondition(waiting.shownCode == "4827" && waiting.connects == 0 && !waiting.suspended)
    let late = "No one typed the code on the computer in time. Try again."
    precondition(waiting.retryPair(late) && !waiting.retryPair(late))
    let expired = asking()
    precondition(expired.retryPair(late) && expired.suspended && expired.code == newCode)
    let refused = asking()
    precondition(!refused.retryPair("Someone at the computer declined.") && !refused.suspended)
    let accepted = asking()
    var kept: Computer?
    accepted.saveComputer = { kept = $0 }
    precondition(accepted.pairedWhileAway(old, "new pin", "Office"))
    precondition(kept?.pinID == "new pin" && kept?.name == "Office")
    precondition(accepted.suspended && !accepted.active && accepted.code.isEmpty)

    for link in [a, b] {
      link.audio.previewReady()
      link.audio.mic = true
      link.active = true
      sessions.focus(link)
      precondition(link.audio.live && link.audio.open)
    }
    precondition(a.audio.mic && !a.audio.live && !a.audio.open)
    precondition(sessions.target(nil, list: true) == nil && sessions.target(a, list: false) === a)
    c.active = true
    sessions.focus(c)
    precondition(!a.audio.open && !b.audio.open)
    sessions.focus(a)
    sessions.focus(b)
    precondition(sessions.front === b && !a.audio.live && b.audio.live)
    b.active = false
    precondition(sessions.front === a && a.audio.live && a.audio.open && !b.audio.open)
    c.active = false
    precondition(sessions.front === a && sessions.target(nil, list: true) === a)
    precondition(sessions.target(nil, list: false) == nil)

    func settle() async { try? await Task.sleep(for: .milliseconds(50)) }
    a.stats.rtt = 12
    await settle()
    var changes = 0
    let watch = sessions.objectWillChange.sink { changes += 1 }
    a.stats.rtt = 12.1
    a.stats.fps = 60
    b.stats.kbps = 1000
    await settle()
    precondition(changes == 0)
    a.stats.rtt = 13
    await settle()
    precondition(changes == 1)
    watch.cancel()
    a.active = false
    precondition(sessions.front == nil && !a.audio.open && a.audio.mic)
    print("Sessions passed")
  }
}
#endif
