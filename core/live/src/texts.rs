//! Texts for a person, in their language.
//!
//! The English text is the key, so the code says what it shows:
//! `tr!("Delay up to {ms} ms", ms = 80)`. An app calls `set` once, before its
//! first screen, with the texts of one language. Without it, or for a text that
//! is missing there or broken, the English shows. Nothing here panics.
//!
//! Only for texts that show on this device. Logs, and words that go to another
//! computer, stay English.
//!
//! `set` reads `{"forms": "o1ooo…", "decimal": ",", "texts": {KEY: TEXT}}`, which
//! tools/texts.py writes. A key has `{}` for each part, and a text has `{0}`,
//! `{1}` for them, so parts can change places. A text with a number of things
//! has one for each form of the language: `{"one": …, "few": …, "other": …}`.
use serde_json::Value;
use std::{collections::HashMap, fmt::Display, sync::OnceLock};

/// A text in the person's language, with `name = value` for each part. Without
/// parts it is a `&'static str`. Each place in the code looks its text up once.
#[macro_export]
macro_rules! tr {
    ($text:literal) => {{
        const _: &str = $crate::texts::whole($text);
        static KEPT: std::sync::OnceLock<Option<$crate::texts::Text>> = std::sync::OnceLock::new();
        $crate::texts::kept(&KEPT, $text, &[]).map_or($text, |t| t.plain())
    }};
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        static KEPT: std::sync::OnceLock<Option<$crate::texts::Text>> = std::sync::OnceLock::new();
        match $crate::texts::kept(&KEPT, $text, &[$(stringify!($name)),+]) {
            Some(t) => t.fill(None, &[$(&$value as &dyn std::fmt::Display),+]),
            None => format!(concat!($text), $($name = $value),+),
        }
    }};
}
/// A text that stays English where it stands, because it goes to another
/// computer or is compared, and is looked up with `said` where it shows.
#[macro_export]
macro_rules! listed {
    ($text:literal) => {{
        const TEXT: &str = $crate::texts::whole($text);
        TEXT
    }};
}
/// A text that depends on a number of things, as whole sentences: the one for
/// 1, and the one for any other number, which has it as `{n}` and is the key.
/// `count!(files, "1 file is ready", "{n} files are ready")`.
#[macro_export]
macro_rules! count {
    ($n:expr, $one:literal, $text:literal $(, $name:ident = $value:expr)* $(,)?) => {{
        static KEPT: std::sync::OnceLock<Option<$crate::texts::Text>> = std::sync::OnceLock::new();
        let n = $n as u64;
        // The compiler checks the names of the parts here.
        let _ = format_args!(concat!($text), n = n $(, $name = $value)*);
        let names = &["n" $(, stringify!($name))*];
        let values: &[&dyn std::fmt::Display] = &[&n $(, &$value)*];
        match $crate::texts::kept(&KEPT, $text, names) {
            Some(t) => t.fill(Some(n), values),
            None => $crate::texts::english(if n == 1 { $one } else { $text }, names, values),
        }
    }};
}

/// The form a number of things takes, as Unicode names them: `1` for one, `f`
/// for few, `m` for many, `o` for other.
type Form = u8;
fn named(form: &str) -> Option<Form> {
    Some(match form {
        "one" => b'1',
        "few" => b'f',
        "many" => b'm',
        "other" => b'o',
        _ => return None,
    })
}
/// A letter for each of 0 to 99, then for 100 to 199, which stand for every
/// larger number with the same last two digits. tools/texts.py knows the rules.
fn form(forms: &str, n: u64) -> Form {
    let at = if n < 100 { n } else { 100 + n % 100 };
    forms.as_bytes().get(at as usize).copied().unwrap_or(b'o')
}

enum Piece {
    Words(String),
    /// Its place among the values.
    Part(usize),
}
/// A translated text, ready to be put together.
pub struct Text {
    rule: &'static str,
    /// The first is for a number that has no form of its own here.
    forms: Vec<(Form, Vec<Piece>)>,
}
impl Text {
    pub fn plain(&self) -> &str {
        match self.forms.first().map(|f| f.1.as_slice()) {
            Some([Piece::Words(all)]) => all,
            _ => "",
        }
    }
    pub fn fill(&self, n: Option<u64>, values: &[&dyn Display]) -> String {
        let form = n.map_or(b'o', |n| form(self.rule, n));
        let found = self.forms.iter().find(|f| f.0 == form).or(self.forms.first());
        let mut out = String::new();
        for piece in found.map_or(&[][..], |f| &f.1) {
            match piece {
                Piece::Words(words) => out += words,
                Piece::Part(i) => out.extend(values.get(*i).map(|v| v.to_string())),
            }
        }
        out
    }
}

struct Table {
    forms: String,
    decimal: String,
    texts: HashMap<String, Value>,
}
static TABLE: OnceLock<Table> = OnceLock::new();

/// The parts of a text, as (words before it, its name), and the words after the
/// last one.
fn parts(text: &str) -> (Vec<(&str, &str)>, &str) {
    let (mut out, mut rest) = (vec![], text);
    while let Some((before, (name, after))) =
        rest.split_once('{').and_then(|(b, a)| Some((b, a.split_once('}')?)))
    {
        out.push((before, name));
        rest = after;
    }
    (out, rest)
}
impl Table {
    fn read(json: &str) -> Option<Self> {
        let Value::Object(mut all) = serde_json::from_str(json).ok()? else { return None };
        let Value::Object(texts) = all.remove("texts")? else { return None };
        Some(Self {
            forms: all.get("forms")?.as_str().filter(|f| f.len() == 200)?.into(),
            decimal: all.get("decimal").and_then(Value::as_str).unwrap_or(".").into(),
            texts: texts.into_iter().collect(),
        })
    }
    /// The translation of `text`. None if there is none, or if its parts aren't
    /// those of the English.
    fn find(&'static self, text: &str, names: &[&str]) -> Option<Text> {
        let (own, end) = parts(text);
        let key = own.iter().fold(String::new(), |key, (before, _)| key + before + "{}") + end;
        let places: Option<Vec<usize>> =
            own.iter().map(|(_, name)| names.iter().position(|n| n == name)).collect();
        let places = places?;
        let read = |words: &str, one: bool| -> Option<Vec<Piece>> {
            let (found, end) = parts(words);
            let (mut out, mut seen) = (vec![], vec![false; names.len()]);
            for (before, i) in found {
                let place = *places.get(i.parse::<usize>().ok()?)?;
                *seen.get_mut(place)? = true;
                if !before.is_empty() {
                    out.push(Piece::Words(before.into()));
                }
                out.push(Piece::Part(place));
            }
            if !end.is_empty() {
                out.push(Piece::Words(end.into()));
            }
            // "One file" may leave out the number, which is the first, if it
            // can't stand for 21 files.
            let whole = places.iter().all(|p| seen[*p] || one && *p == 0);
            (whole && !out.is_empty()).then_some(out)
        };
        let mut forms = match self.texts.get(&key)? {
            Value::String(words) => vec![(b'o', read(words, false)?)],
            Value::Object(all) => {
                let one = |(form, words): (&String, &Value)| {
                    let form = named(form)?;
                    // In Russian "one" is 21 as well, and in French 0.
                    let one = form == b'1' && self.forms.match_indices('1').all(|(n, _)| n == 1);
                    Some((form, read(words.as_str()?, one)?))
                };
                all.iter().map(one).collect::<Option<Vec<_>>>()?
            }
            _ => return None,
        };
        let other = forms.iter().position(|f| f.0 == b'o')?;
        forms.swap(0, other);
        Some(Text { rule: &self.forms, forms })
    }
    fn number(&self, value: f32, places: usize) -> String {
        format!("{value:.places$}").replace('.', &self.decimal)
    }
}

/// The language of this app, once, before the first text is shown. False if it
/// can't be read or one is set: a new language shows after a restart.
pub fn set(json: &str) -> bool {
    Table::read(json).is_some_and(|t| TABLE.set(t).is_ok())
}
/// A text marked `listed!`, or of the list that every viewer has
/// (clients/icons/icons.json). Any other comes back as it is. Its parts
/// stay as they stand there, `{name}`, for the caller to fill.
pub fn said(text: &str) -> String {
    let all: Vec<_> = parts(text).0.iter().map(|(_, name)| (*name, format!("{{{name}}}"))).collect();
    let names: Vec<_> = all.iter().map(|(name, _)| *name).collect();
    let values: Vec<_> = all.iter().map(|(_, part)| part as &dyn Display).collect();
    TABLE.get().and_then(|t| t.find(text, &names)).map_or_else(|| text.into(), |t| t.fill(None, &values))
}
/// A number with this many decimals, written as the language does.
pub fn number(value: f32, places: usize) -> String {
    TABLE.get().map_or_else(|| format!("{value:.places$}"), |t| t.number(value, places))
}
/// For `tr!` and `listed!`: a text without parts. One with `{name}` in it doesn't
/// compile, or a person would read "{name}".
pub const fn whole(text: &'static str) -> &'static str {
    let (all, mut i) = (text.as_bytes(), 0);
    while i < all.len() {
        assert!(all[i] != b'{', "a text with a part needs its value: tr!(\"… {{name}}\", name = …)");
        i += 1;
    }
    text
}
/// For `tr!` and `count!`: this place's translation, looked up the first time.
pub fn kept(
    kept: &'static OnceLock<Option<Text>>,
    text: &str,
    names: &[&str],
) -> Option<&'static Text> {
    let table = TABLE.get()?;
    kept.get_or_init(|| table.find(text, names)).as_ref()
}
/// For `count!`.
pub fn english(text: &str, names: &[&str], values: &[&dyn Display]) -> String {
    let (all, end) = parts(text);
    let mut out = String::new();
    for (before, name) in all {
        out += before;
        let value = names.iter().position(|n| *n == name).and_then(|i| values.get(i));
        out.extend(value.map(|v| v.to_string()));
    }
    out + end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The forms of 0 to 199 by a rule, as tools/texts.py writes them.
    fn forms(rule: fn(u8) -> char) -> String {
        (0..200).map(rule).collect()
    }
    fn german(n: u8) -> char {
        if n == 1 { '1' } else { 'o' }
    }
    fn french(n: u8) -> char {
        if n < 2 { '1' } else { 'o' }
    }
    fn russian(n: u8) -> char {
        match (n % 10, n % 100) {
            (1, not) if not != 11 => '1',
            (2..=4, not) if !(12..=14).contains(&not) => 'f',
            _ => 'm',
        }
    }
    /// Not `set`: the other tests of this process read English.
    fn table(texts: &str) -> &'static Table {
        table_by(russian, texts)
    }
    fn table_by(rule: fn(u8) -> char, texts: &str) -> &'static Table {
        let json = format!(r#"{{"forms": "{}", "decimal": ",", "texts": {texts}}}"#, forms(rule));
        Box::leak(Box::new(Table::read(&json).unwrap()))
    }

    #[test]
    fn english_without_a_language() {
        let (name, ms) = ("studio", 12);
        assert_eq!(tr!("Smooth"), "Smooth");
        assert_eq!(tr!("{who} took {ms} ms", who = name, ms = ms), "studio took 12 ms");
        let files = |n: usize| count!(n, "1 file for {who}", "{n} files for {who}", who = name);
        assert_eq!((files(1), files(3)), ("1 file for studio".into(), "3 files for studio".into()));
        assert_eq!(number(1.25, 1), "1.2");
        assert_eq!(said("Mute speakers on {name}"), "Mute speakers on {name}");
    }
    #[test]
    fn parts_change_places() {
        let t = table(r#"{"{} took {} ms": "{1} мс: {0}", "Smooth": "Плавно"}"#);
        let text = t.find("{who} took {ms} ms", &["ms", "who"]).unwrap();
        assert_eq!(text.fill(None, &[&12, &"studio"]), "12 мс: studio");
        assert_eq!(t.find("Smooth", &[]).unwrap().plain(), "Плавно");
        assert_eq!(t.number(2.5, 1), "2,5");
    }
    #[test]
    fn a_form_for_each_number() {
        let t = table(r#"{"{} files": {"one": "{0} файл", "few": "{0} файла", "many": "{0} файлов", "other": "{0} файла"}}"#);
        let text = t.find("{n} files", &["n"]).unwrap();
        let said = [1, 3, 5, 11, 21, 112].map(|n| text.fill(Some(n), &[&n]));
        assert_eq!(said, ["1 файл", "3 файла", "5 файлов", "11 файлов", "21 файл", "112 файлов"]);
        assert_eq!([0, 1, 100, 101, 1_000_001].map(|n| form(&forms(french), n)), *b"11ooo");
    }
    #[test]
    fn only_a_one_that_means_1_may_leave_the_number_out() {
        let one = r#"{"{} files": {"one": "1 file", "other": "{0} files"}}"#;
        let few = r#"{"{} files": {"one": "{0} file", "few": "files", "other": "{0} files"}}"#;
        let other = r#"{"{} files": {"one": "{0} file", "other": "files"}}"#;
        let ok = |rule, texts| table_by(rule, texts).find("{n} files", &["n"]).is_some();
        assert!(ok(german, one) && !ok(german, few) && !ok(german, other));
        for rule in [russian, french] {
            assert!(!ok(rule, one) && !ok(rule, few));
        }
    }
    /// The cases that every app's reading of these files is tested with.
    #[test]
    fn numbers_as_in_every_app() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../../texts/counting.json")).unwrap();
        for case in cases {
            let table = Table::read(&case.to_string()).map(|t| &*Box::leak(Box::new(t)));
            let text = table.and_then(|t| t.find("{n} files for {who}", &["n", "who"]));
            for said in case["said"].as_array().unwrap() {
                let n = said[0].as_u64().unwrap();
                let own = if n == 1 { "1 file for {who}" } else { "{n} files for {who}" };
                let values: [&dyn Display; 2] = [&n, &"Sam"];
                let got = text.as_ref().map_or_else(|| english(own, &["n", "who"], &values), |t| t.fill(Some(n), &values));
                assert_eq!(got, said[1].as_str().unwrap(), "{}", case["why"]);
            }
        }
    }
    #[test]
    fn a_broken_text_is_none() {
        let t = table(
            r#"{"A {}": "без", "B {}": "{0} {1}", "C {}": "{x}", "D {}": 5, "E {}": {"one": "{0}"},
                "F {}": {"few": "{0}", "other": 1}, "G": "", "H {}": "{0", "I {} {}": {"one": "{0}", "other": "{0} {1}"}}"#,
        );
        for text in ["A {n}", "B {n}", "C {n}", "D {n}", "E {n}", "F {n}", "G", "H {n}", "I {n} {who}", "Not there"] {
            assert!(t.find(text, &["n", "who"]).is_none(), "{text}");
        }
        for json in ["", "[]", "{}", r#"{"forms": "o"}"#, r#"{"forms": "o1o", "texts": {}}"#] {
            assert!(Table::read(json).is_none(), "{json}");
        }
    }
}
