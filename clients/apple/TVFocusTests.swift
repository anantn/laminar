import XCTest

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

  private func walk(_ name: String) throws {
    if name == "steam-home" || name == "steam-more" {
      let home = name == "steam-home"
      let preview = home ? ["--tv-preview", "home-0-0"] : ["--ui-preview", "--ui-stream", "1920x1080", "--tv-more"]
      let moves = home ? "up,down,left" : "up,up,up,up,up"
      app.launchArguments = ["-AppleLanguages", "(en)", "--steam-moves", moves] + preview
      app.launch()
      defer { app.terminate() }
      let start = app.buttons[home ? "Controllers" : "Show stats"]
      let end = app.buttons[home ? "Add with your phone" : "Sound off"]
      XCTAssertTrue(start.wait(for: \.hasFocus, toEqual: true, timeout: 4), "\(name) start")
      XCTAssertTrue(end.wait(for: \.hasFocus, toEqual: true, timeout: 6), "\(name) end")
      return
    }
    if name == "typing" { return try typing() }
    if name == "more" { return try more() }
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
