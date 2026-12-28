import XCTest
import notify

@MainActor
final class TVFocusTests: XCTestCase {
  private lazy var app = XCUIApplication()
  private let directions: [XCUIRemote.Button] = [.up, .down, .left, .right]

  func testFocus() throws {
    let previews = try XCTUnwrap(ProcessInfo.processInfo.environment["PREVIEWS"])
    for name in previews.split(separator: " ") {
      do { try walk(String(name)) } catch { XCTFail("\(name) \(error)") }
    }
  }

  /// Every row of a computer's page that opens choices shows them, and keeps the one picked.
  private func choices() throws {
    func focused() throws -> String {
      var found: [String] = []
      func all(_ e: XCUIElementSnapshot) { found += [e.label, e.value as? String ?? ""].filter { !$0.isEmpty }; e.children.forEach(all) }
      func visit(_ e: XCUIElementSnapshot) { if e.hasFocus { all(e) } else { e.children.forEach(visit) } }
      visit(try app.snapshot())
      return found.joined(separator: "|")
    }
    func down(to label: String) throws {
      for _ in 0..<12 {
        if try focused().contains(label) { return }
        XCUIRemote.shared.press(.down)
        Thread.sleep(forTimeInterval: 0.6)
      }
      XCTFail("choices: no way down to \(label), at \(try focused())")
    }
    func picture(_ name: String) {
      let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
      (shot.name, shot.lifetime) = (name, .keepAlways)
      add(shot)
    }
    func press(_ button: XCUIRemote.Button, for time: TimeInterval = 0.1) {
      XCUIRemote.shared.press(button, forDuration: time)
      Thread.sleep(forTimeInterval: 1.5)
    }
    func check(_ want: String..., at step: String) throws {
      let now = try focused()
      XCTAssertTrue(want.allSatisfy(now.contains), "choices: \(step) is at \(now), not \(want)")
    }
    for (row, first, choice) in [("Screen", "Exclusive display", "Workshop’s screen"), ("Bandwidth", "Automatic", "Up to 20 Mb/s")] {
      app.launchArguments = ["-AppleLanguages", "(en)", "--tv-preview", "edit"]
      app.launch()
      defer { app.terminate() }
      Thread.sleep(forTimeInterval: 2)
      try down(to: row)
      press(.select)
      try check(first, at: "\(row), open")
      picture("choices-\(row)")
      try down(to: choice)
      press(.menu)
      try check(row, first, at: "\(row), after Back")
      press(.select)
      try down(to: choice)
      press(.select)
      try check(row, choice, at: "\(row), chosen")
      picture("choices-\(row)-chosen")
      press(.select)
      try check(choice, at: "\(row), open again")
      picture("choices-\(row)-again")
      press(.menu)
      try down(to: "Save")
      press(.select)
      press(.select, for: 1.5)
      try down(to: "Edit Workshop")
      press(.select)
      try down(to: row)
      try check(row, choice, at: "\(row), saved")
    }
  }

  /// A Steam Controller moves one row at a time, through the same code as on a device.
  /// Reading the controller itself has no simulator: see SteamPadTests and SteamMenuTests.
  private func steam(home: Bool) throws {
    app.launchArguments = ["-AppleLanguages", "(en)", "--steam-moves"]
      + (home ? ["--tv-preview", "home-0-0"] : ["--ui-preview", "--ui-stream", "1920x1080", "--tv-more"])
    app.launch()
    defer { app.terminate() }
    let what = home ? "steam-home" : "steam-more"
    /// The row with the focus: its texts and its place, as two rows say no name while they are lit.
    func lit() throws -> (text: String, y: CGFloat)? {
      func texts(_ e: XCUIElementSnapshot) -> [String] { [e.label, e.value as? String ?? ""].filter { !$0.isEmpty } + e.children.flatMap(texts) }
      func find(_ e: XCUIElementSnapshot) -> XCUIElementSnapshot? { e.hasFocus ? e : e.children.lazy.compactMap(find).first }
      return find(try app.snapshot()).map { (texts($0).joined(separator: "|"), $0.frame.midY) }
    }
    func wait(_ step: String, until good: ((text: String, y: CGFloat)) -> Bool) throws -> CGFloat {
      var last: (text: String, y: CGFloat)?
      for _ in 0..<40 {
        last = try lit()
        if let last, good(last) { return last.y }
        Thread.sleep(forTimeInterval: 0.1)
      }
      throw Failure("\(step) is at \(last?.text ?? "nothing"), \(last?.y ?? 0)")
    }
    var y = try wait("\(what), the start") { $0.text.contains(home ? "Add with your phone" : "End session") }
    Thread.sleep(forTimeInterval: 0.5)
    // Up through the whole menu and down again. Nil is a row without a name.
    let steps: [(String, String?)] = home ? [("up", "Controllers"), ("down", nil), ("left", "Add with your phone")]
      : [("up", "Show stats"), ("up", nil), ("up", nil), ("up", "Delete"), ("up", "Sound"),
         ("down", "Delete"), ("down", nil), ("down", nil), ("down", "Show stats"), ("down", "End session")]
    for (i, (move, row)) in steps.enumerated() {
      let from = y
      notify_post("in.kix.laminar.steam.\(move)")
      y = try wait("\(what), \(move) as move \(i + 1)") {
        (move == "left" || (move == "up" ? $0.y < from - 5 : $0.y > from + 5)) && row.map($0.text.contains) ?? true
      }
      Thread.sleep(forTimeInterval: 0.3)
      print("\(what)\t\(move)\t\(try lit()?.text ?? "")\t\(Int(y))")
    }
  }

  private func walk(_ name: String) throws {
    if name == "steam-home" || name == "steam-more" { return try steam(home: name == "steam-home") }
    if name == "typing" { return try typing() }
    if name == "more" { return try more() }
    if name == "choices" { return try choices() }
    let home = name.hasPrefix("home-") || ["busy", "forgotten", "not-asked", "denied"].contains(name)
    let expected: Int
    var mode = name, extra: [String] = []
    switch name {
    case "not-asked", "denied":
      expected = 4
      mode = "home-0-0"
      extra = ["--local-search", name == "denied" ? "denied" : "ask"]
    case "sessions", "session":
      expected = name == "sessions" ? 8 : 2 // The opened session can also have notable events.
      mode = "sessions"
      extra = ["--focus-history"]
      if name == "session" { extra += ["--tv-session", "1"] }
    case "busy", "forgotten": expected = 7
    case "controllers", "scan": expected = 1
    case "ask", "ask-ssh", "ask-failed": expected = 2
    default: expected = 3 + name.split(separator: "-").compactMap { Int($0) }.reduce(0, +)
    }
    app.launchArguments = ["-AppleLanguages", "(en)", "--tv-preview", mode] + extra
    let chart = "Delay, frame rate, and data rate from "
    var controls = Set<String>(), bottom = Set<String>()

    // One snapshot keeps all the row comparisons in the same scroll position.
    func focused() throws -> String {
      for turn in 0..<30 {
        var items: [XCUIElementSnapshot] = []
        func visit(_ e: XCUIElementSnapshot) {
          if e.isEnabled && (e.elementType == .button || e.elementType == .switch || e.label.hasPrefix(chart) || e.hasFocus) {
            items.append(e)
          } else {
            e.children.forEach(visit)
          }
        }
        visit(try app.snapshot())
        // The charts have the focus without saying so.
        let quiet = name == "session" && turn > 9 ? items.first { $0.label.hasPrefix(chart) } : nil
        if items.count >= expected, let here = items.first(where: { $0.hasFocus }) ?? quiet {
          let labels = Set(items.map(\.label))
          let ready = name == "session" ? labels.contains { $0.hasPrefix(chart) } : labels.contains("Controllers") == (home || name == "controllers")
          if ready && labels.count == items.count && !labels.contains("") {
            controls.formUnion(labels)
            if !items.contains(where: { $0.frame.midY > here.frame.midY + 40 }) { bottom.insert(here.label) }
            return here.label
          }
        }
        Thread.sleep(forTimeInterval: 0.1)
      }
      throw Failure("\(name) missing controls, unique labels or focus\n\(app.debugDescription)")
    }
    func press(_ i: Int) throws -> String {
      XCUIRemote.shared.press(directions[i])
      return try focused()
    }

    app.launch()
    defer { app.terminate() }
    let start = try focused()
    var queue = [start], paths = [start: [Int]()], moves = [String: [String]]()
    var here = start, index = 0
    while index < queue.count {
      let from = queue[index]
      index += 1
      for i in directions.indices {
        if here != from {
          if here != start {
            app.launch()
            here = try focused()
          }
          for step in paths[from]! { here = try press(step) }
          guard here == from else { throw Failure("\(name) replay reached \(here) instead of \(from)") }
        }
        here = try press(i)
        moves[from, default: []].append(here)
        if paths[here] == nil {
          queue.append(here)
          paths[here] = paths[from]! + [i]
        }
        // The reverse press needn't lead back, e.g. across unequal rows.
        if here != from && i != directions.indices.last { here = try press(i ^ 1) }
      }
    }

    if name == "controllers" {
      // Nothing to press on this page: Back must still reach it, and not the system.
      app.launch()
      _ = try focused()
      XCUIRemote.shared.press(.menu)
      XCTAssertTrue(app.buttons["Controllers"].waitForExistence(timeout: 5), "Back leaves the page")
      XCTAssertEqual(app.state, .runningForeground)
    }
    print("\n\(name)\nfrom\tup\tdown\tleft\tright")
    for from in queue { print(([from] + moves[from]!).joined(separator: "\t")) }
    let reached = Set(queue)
    if name != "session" { XCTAssertEqual(reached.count, expected, "\(name) control count") }
    XCTAssertTrue(controls == reached, "\(name) unreachable: \(controls.subtracting(reached))")
    var back = Set([start])
    for _ in queue {
      for from in queue where !back.isDisjoint(with: moves[from]!) { back.insert(from) }
    }
    XCTAssertTrue(back == reached, "\(name) no return: \(reached.subtracting(back))")
    if home {
      for from in queue {
        if from != "Controllers" { XCTAssertNotEqual(from, moves[from]![0], "\(name) up") }
        if !bottom.contains(from) { XCTAssertNotEqual(from, moves[from]![1], "\(name) down") }
      }
    }
  }

  /// More opens on End session. Down from there is the first row, and up from that End session.
  private func more() throws {
    app.launchArguments = ["-AppleLanguages", "(en)", "--ui-preview", "--ui-stream", "1920x1080", "--tv-more"]
    app.launch()
    defer { app.terminate() }
    let lit = app.descendants(matching: .any).matching(NSPredicate(format: "hasFocus == YES")).firstMatch
    func row(after press: XCUIRemote.Button? = nil) throws -> String {
      if let press { XCUIRemote.shared.press(press) }
      guard lit.waitForExistence(timeout: 5) else { throw Failure(app.debugDescription) }
      Thread.sleep(forTimeInterval: 0.5)
      return lit.label
    }
    _ = app.buttons["End session"].waitForExistence(timeout: 10)
    XCTAssertEqual(try row(), "End session")
    let first = try row(after: .down)
    XCTAssertTrue(first.hasPrefix("Sound"), first)
    XCTAssertEqual(try row(after: .up), "End session")
    XCTAssertEqual(try row(after: .down), first)
    var rows = [first]
    for _ in 0..<5 { rows.append(try row(after: .down)) }
    // Bandwidth and Frame rate, the third and fourth, say no name while they are lit.
    XCTAssertEqual([rows[1], rows[4], rows[5]], ["Delete", "Show stats", "End session"])
    XCTAssertEqual(try row(after: .up), rows[4])
  }

  private func typing() throws {
    app.launchArguments = ["-AppleLanguages", "(en)", "--ui-preview", "--ui-stream", "1920x1080", "--tv-typing"]
    app.launch()
    defer { app.terminate() }
    let remote = XCUIRemote.shared
    let elements = app.descendants(matching: .any)
    let picture = elements["tv-picture"]
    let letter = elements.matching(NSPredicate(format: "label ==[c] 'a'")).firstMatch
    let done = elements.matching(NSPredicate(format: "label ==[c] 'Done'")).firstMatch

    // The keyboard opens on its first letter and reports the focus as a whole:
    // the lit key is only drawn larger. Done stands below everything.
    func first() throws -> String {
      guard letter.waitForExistence(timeout: 5) else { throw Failure(app.debugDescription) }
      for _ in 0..<20 {
        if letter.frame.width > elements.matching(NSPredicate(format: "label ==[c] 'b'")).firstMatch.frame.width {
          remote.press(.select)
          return letter.label
        }
        Thread.sleep(forTimeInterval: 0.1)
      }
      throw Failure("The first letter isn’t lit\n\(app.debugDescription)")
    }
    func finish() throws {
      for _ in 0..<8 where !done.hasFocus { remote.press(.down) }
      guard done.hasFocus else { throw Failure("Couldn’t reach Done\n\(app.debugDescription)") }
      remote.press(.select)
    }
    func checkPicture(_ expected: String) {
      XCTAssertTrue(done.waitForNonExistence(timeout: 5))
      XCTAssertTrue(letter.waitForNonExistence(timeout: 5))
      XCTAssertTrue(picture.wait(for: \.hasFocus, toEqual: true, timeout: 5))
      XCTAssertEqual(picture.value as? String, expected)
    }

    let expected = try first()
    try finish()
    checkPicture(expected)

    // Type is the top spot on the six-spot menu. Reopen it in the same session.
    remote.press(.playPause)
    guard app.buttons["Close"].waitForExistence(timeout: 3) else { throw Failure(app.debugDescription) }
    remote.press(.up)
    guard app.buttons["Type"].waitForExistence(timeout: 3) else { throw Failure(app.debugDescription) }
    remote.press(.select)
    _ = try first()
    remote.press(.menu)
    checkPicture(expected)
  }

  private struct Failure: Error {
    let reason: String
    init(_ reason: String) { self.reason = reason }
  }
}
