import Foundation

// Texts in the person's language. The English text is the key, so the code says
// what it shows. A text that is missing or broken shows in English.
// core/live/src/texts.rs does the same for what
// the core says, from the same files, which tools/texts.py writes.
// texts/counting.json has the cases that every app is tried with.

/// A text without parts, T("Pair again"), or with some, T("Pair with \(name)").
/// A part is a name or a number, never a piece of a sentence. SwiftUI shows what
/// comes out as it is: texts with **bold** go through `styled`.
func T(_ text: Said) -> String { Say.own?.find(text) ?? text.english }
/// For a number of things, with a whole sentence for 1 and for every other number,
/// which is the key: N(n, "1 file for \(name)", "\(n) files for \(name)").
func N(_ n: Int, _ one: Said, _ many: Said) -> String { Say.own?.find(many, n) ?? (n == 1 ? one : many).english }
/// A text of the list that every viewer has (clients/icons/icons.json).
func said(_ text: String) -> String { T(Said(stringLiteral: text)) }
/// A number with this many decimals, written as the language does.
func decimals(_ value: Double, _ places: Int) -> String {
  let text = String(format: "%.\(places)f", value)
  return Say.own.map { text.replacingOccurrences(of: ".", with: $0.decimal) } ?? text
}
/// A translated text whose **bold** and [links](https://…) show.
func styled(_ text: String) -> AttributedString { (try? AttributedString(markdown: text)) ?? AttributedString(text) }

struct Said: ExpressibleByStringInterpolation {
  struct StringInterpolation: StringInterpolationProtocol {
    var english = "", key = "", values: [String] = [], number: [Bool] = []
    init(literalCapacity: Int, interpolationCount: Int) {}
    mutating func appendLiteral(_ text: String) {
      english += text
      key += text
    }
    mutating func appendInterpolation(_ value: some CustomStringConvertible) {
      english += value.description
      key += "{}"
      values.append(value.description)
      number.append(value is any BinaryInteger)
    }
  }
  let english: String, key: String, values: [String], number: [Bool]
  init(stringLiteral text: String) { (english, key, values, number) = (text, text, [], []) }
  init(stringInterpolation i: StringInterpolation) { (english, key, values, number) = (i.english, i.key, i.values, i.number) }
}

enum Say {
  /// The person's language. No language is English. There is none yet but a
  /// made-up one, for the versions that pictures are made of.
  static let own: Own? = {
    #if FIXTURE || UI_TEST
    let all = CommandLine.arguments
    guard let i = all.firstIndex(of: "--ui-texts"), i + 1 < all.count, let json = try? String(contentsOfFile: all[i + 1], encoding: .utf8) else { return nil }
    _ = live_texts(json)
    return Own(json)
    #else
    return nil
    #endif
  }()
  /// Before the first screen: the core has to know as well.
  static func start() { _ = own }

  struct Own {
    /// By key, with {} for each part.
    private let texts: [String: Any]
    /// Which form a number takes: a letter for each of 0 to 99, then for 100 to
    /// 199, which stand for every larger number with the same last two digits.
    private let forms: [Character]
    let decimal: String

    init?(_ json: String) {
      guard let all = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any], let texts = all["texts"] as? [String: Any],
            let forms = all["forms"] as? String, forms.count == 200 else { return nil }
      (self.texts, self.forms, decimal) = (texts, Array(forms), all["decimal"] as? String ?? ".")
    }

    func find(_ text: Said, _ n: Int? = nil) -> String? {
      let size = text.values.count
      let count = n.flatMap { n in text.values.indices.first { text.number[$0] && text.values[$0] == "\(n)" } }
      // Whether it has all parts of the English. "One" may leave the number out,
      // but only where it is no other number, as 0 or 21.
      func whole(_ words: Any?, _ one: Bool) -> String? {
        guard let words = words as? String else { return nil }
        let used = Set(words.matches(of: #/\{(\w+)\}/#).map { Int($0.1) ?? -1 })
        return used.allSatisfy { 0..<size ~= $0 } && (0..<size).allSatisfy { used.contains($0) || one && $0 == count } ? words : nil
      }
      func fill(_ words: String) -> String { words.replacing(#/\{(\w+)\}/#) { text.values[Int($0.1)!] } }
      guard let own = texts[text.key] as? [String: Any] else { return whole(texts[text.key], false).map(fill) }
      let only = forms.firstIndex(of: "1") == 1 && forms.lastIndex(of: "1") == 1
      guard let other = own["other"] as? String, own.allSatisfy({ whole($1, only && $0 == "one") != nil }) else { return nil }
      let form = n.map { forms[$0 < 100 ? max($0, 0) : 100 + $0 % 100] }
      return fill(own[form == "1" ? "one" : form == "f" ? "few" : form == "m" ? "many" : "other"] as? String ?? other)
    }
  }
}
