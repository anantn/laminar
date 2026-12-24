import Foundation

// Every case of texts/counting.json, which every app that reads a language's file tries.
let cases = try JSONSerialization.jsonObject(with: Data(contentsOf: URL(filePath: CommandLine.arguments[1]))) as! [[String: Any]]
var wrong = 0
func expect(_ got: String, _ want: String, _ why: String) {
  if got != want { wrong += 1; print("\(why): “\(got)”, not “\(want)”") }
}
for c in cases {
  let own = Say.Own(String(data: try JSONSerialization.data(withJSONObject: c), encoding: .utf8)!), name = "Sam"
  for said in c["said"] as! [[Any]] {
    let n = said[0] as! Int
    let one: Said = "1 file for \(name)", many: Said = "\(n) files for \(name)"
    expect(own?.find(many, n) ?? (n == 1 ? one : many).english, said[1] as! String, c["why"] as! String)
  }
}
// The number is the part that is one, not a name that looks like it.
let name = "1", n = 1
let own = Say.Own(#"{"forms": "\#("o1" + String(repeating: "o", count: 198))", "decimal": ",", "texts": {"Ready": "Bereit", "{} let in {}": {"one": "{0} und noch eins", "other": "{1} über {0}"}, "Broken {}": "Kaputt"}}"#)!
expect(own.find("\(name) let in \(n)", n) ?? "", "1 und noch eins", "two parts")
expect(own.find("Ready") ?? "", "Bereit", "no parts")
expect(own.find("Broken \(name)") ?? "English", "English", "a part is missing")
expect(T("Pair with \(name)"), "Pair with 1", "no language")
expect(N(1, "1 file", "\(1) files"), "1 file", "no language, one")
expect(decimals(1.25, 1), "1.2", "no language, a number")
print(wrong == 0 ? "ok" : "\(wrong) wrong")
exit(wrong == 0 ? 0 : 1)
