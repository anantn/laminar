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
    let chart = "Delay, frame rate and bitrate from "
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
          let ready = name == "session" ? labels.contains { $0.hasPrefix(chart) } : labels.contains("Controllers") == home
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

  private struct Failure: Error {
    let reason: String
    init(_ reason: String) { self.reason = reason }
  }
}
