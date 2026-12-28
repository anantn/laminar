import json
from pathlib import Path
import subprocess
import tempfile
import unittest

if __package__:
    from . import texts
else:
    import texts


def shown(name, code):
    return [texts.spelled(l.text, l.parts) for l in texts.texts_of(name, code)]


class Reading(unittest.TestCase):
    def test_each_language_and_its_parts(self):
        same = ["Pair with {name}"]
        self.assertEqual(shown("a.swift", r'Text("Pair with \(computer.title)") // "Not this one"'), same)
        self.assertEqual(shown("a.cs", r'''var c = '"'; note = $"Pair with {NameAt(host)}";'''), same)
        self.assertEqual(shown("a.kt", r'text("Pair with $host")'), same)
        self.assertEqual(shown("a.kt", r'text("Pair with ${host.name}")'), same)
        self.assertEqual(shown("a.rs", "fn a<'a>() { p.text(&format!(\"Pair with {host}\")) }"), same)
        self.assertEqual(shown("a.js", "const r = /['\"`]/; show(`Pair with ${host.name}`);"), same)
        self.assertEqual(shown("a.xaml", '<Button Content="Pair now"/><!-- <Button Content="Not this"/> -->'), ["Pair now"])
        self.assertEqual(shown("a.html", '<p title="Pair now">Not connected\n  yet</p>'), ["Pair now", "Not connected yet"])

    def test_a_string_inside_a_part_is_not_the_end(self):
        self.assertEqual(shown("a.swift", r'Text("Saved \(ok ? "a" : "b") files here") + Text("More to come")'), ["Saved {ok} files here", "More to come"])
        self.assertEqual(shown("a.cs", 'x = $"Saved {(ok ? "a" : "b")} files here";'), ["Saved {ok} files here"])
        self.assertEqual(len(shown("a.js", "x = `Saved ${n > 1 ? `${n} big` : 'one'} files here`; y = 'And more'")), 2)

    def test_escapes_and_lines(self):
        self.assertEqual(shown("a.rs", 'a(b"Not This One", "It didn\\u{2019}t\\\n      come back")'), ["It didn’tcome back"])
        self.assertEqual(shown("a.kt", 'text("It didn\\u2019t work")'), ["It didn’t work"])

    def test_what_nobody_sees_is_left_out(self):
        self.assertEqual(shown("a.rs", 'eprintln!("Could not open it"); x.context("reading the file")?; #[doc = "Some words"] a("a-b/c_d");'), [])
        self.assertEqual(shown("a.swift", 'Image(systemName: "Some name"); print("Not for people")'), [])
        self.assertEqual(shown("a.rs", 'a("Shown here");\n#[cfg(test)]\nmod tests {\n a("Only in a test");\n}'), ["Shown here"])

    def test_a_semicolon_in_a_sentence(self):
        self.assertEqual(shown("a.kt", 'text("It lasts two minutes; pair again."); text("a: 1;b")'), ["It lasts two minutes; pair again."])

    def test_what_is_marked_is_always_in(self):
        self.assertEqual(shown("a.rs", 'tr!("stutter"); tr!(\n  "{ms} ms",\n ms = 1); "not this"'), ["stutter", "{ms} ms"])
        found = texts.texts_of("a.rs", 'count!(all.len(), "One file", "{n} files", who = "x"); a("More")')
        self.assertEqual([(l.text, l.one) for l in found], [("{} files", "One file"), ("More", None)])

    def test_two_parts_of_one_name(self):
        self.assertEqual(shown("a.kt", 'text("From $name to ${other.name} and back")'), ["From {name} to {name2} and back"])


class Whole(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        self.put("clients/apple/A.swift", 'Text(T("Pair with \\(host.name)"))\nText(T("Keep session logs"))\n')
        self.put("clients/web/web/main.js", "show(T`Pair with ${computer}`); show(T`Keep session logs`); show(T`Couldn’t reach that computer today.`);\n")
        self.put("clients/icons/icons.json", '{"panel": {"_": "Not this", "items": [{"id": "Mic", "title": "Microphone"}]}}')
        self.put("texts/notes.json", '{"notes": {"Keep session logs": "A switch"}, "not shown": []}')

    def tearDown(self):
        self.dir.cleanup()

    def put(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_the_list(self):
        said = json.loads(texts.listed(texts.collect(self.root), texts.notes(self.root)))
        self.assertEqual(said, [
            {"text": "Couldn’t reach that computer today.", "apps": ["web"]},
            {"text": "Keep session logs", "apps": ["apple", "web"], "note": "A switch"},
            {"text": "Microphone", "apps": ["panel"]},
            {"text": "Pair with {name}", "apps": ["apple", "web"]},
        ])

    def test_a_merge_hears_of_new_ones_and_of_near_ones(self):
        self.put(texts.LIST, texts.listed(texts.collect(self.root), texts.notes(self.root)))
        self.assertEqual(texts.news(texts.collect(self.root), self.root), [])
        self.put("clients/apple/B.swift", 'Text("Couldn’t reach this computer today.")')
        self.assertEqual(texts.news(texts.collect(self.root), self.root), [
            "new text: Couldn’t reach this computer today.",
            "nearly the same: Couldn’t reach this computer today. / Couldn’t reach that computer today.",
        ])

    def test_a_straight_apostrophe_is_named(self):
        self.put("clients/apple/B.swift", '\nText(T("It didn\'t work"))')
        self.assertEqual(texts.problems(self.root), ["clients/apple/B.swift:2 has a straight apostrophe. Write it with ’: It didn’t work"])

    def test_a_text_within_a_part(self):
        self.put("clients/windows/app/A.xaml.cs", 'a = $"{address} · {(there ? T("Local network") : T("Far away"))}";')
        self.assertLessEqual({"Local network", "Far away"}, set(texts.collect(self.root)))

    def test_a_made_up_language(self):
        self.put("clients/windows/app/A.xaml.cs", 'a = N(n, $"1 file for {who}", $"{n} files for {who}");')
        said = json.loads(texts.made_up(self.root))
        self.assertEqual(said["texts"]["Pair with {}"], "[Påïr wïth {0} ẋẋẋẋ ẋẋẋẋ]")
        self.assertEqual(said["texts"]["{} files for {}"], {"one": "[1 fïlé för {1} ẋẋẋẋ ẋẋẋẋ]", "other": "[{0} fïléš för {1} ẋẋẋẋ ẋẋẋẋ]"})
        by = lambda language: "".join(texts.forms(language)[n] for n in (0, 1, 2, 5, 11, 21, 101, 112))  # noqa: E731
        self.assertEqual([by(l) for l in ("en", "fr-CA", "ru", "pl", "cs", "ja")], ["o1oooooo", "11oooooo", "m1fmm11m", "m1fmmmmm", "o1fooooo", "oooooooo"])

    def test_an_unmarked_text_is_named_where_the_app_is_done(self):
        self.put("clients/windows/app/A.xaml.cs", 'a = T("Pair now");\nb = "Pair later";\nc = N(n, $"1 file", $"{n} files");')
        self.put("clients/windows/app/A.xaml", """<A Text="{local:Tr Text='Pair now'}"/>""")
        self.assertEqual(texts.problems(self.root), ["clients/windows/app/A.xaml.cs:2 isn't marked for translation: Pair later"])

    def test_a_part_without_its_value_is_named(self):
        for code, empty in (('T("{name} listens")', True), ('F("{name} listens", name)', False), ('T("It listens")', False)):
            [l] = texts.texts_of("a.kt", code)
            self.assertEqual(l.empty, empty, code)

    def test_a_change_reaches_every_app(self):
        self.assertEqual(texts.change("Pair with {name}", "Use {name}’s screen", self.root), 2)
        self.assertEqual(texts.change("Keep session logs", "Keep logs", self.root), 2)
        self.assertEqual((self.root / "clients/apple/A.swift").read_text(), 'Text(T("Use \\(host.name)’s screen"))\nText(T("Keep logs"))\n')
        self.assertIn("show(T`Use ${computer}’s screen`); show(T`Keep logs`);", (self.root / "clients/web/web/main.js").read_text())
        with self.assertRaises(SystemExit):
            texts.change("Pair with {name}", "Pair with {other}", self.root)


if __name__ == "__main__":
    unittest.main()
