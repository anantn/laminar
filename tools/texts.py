#!/usr/bin/env python3
"""Every text that a person reads in Laminar, from all the apps, in one list.

    tools/texts.py                     write texts/list.json from the code
    tools/texts.py --made-up FILE      a made-up language, to look at every page with
    tools/texts.py --check             say what is wrong in the code, and change nothing
    tools/texts.py --alike             texts that nearly match, from different apps
    tools/texts.py --find WORDS        where a text is
    tools/texts.py --change OLD NEW    change a text in every app that has it
    tools/texts.py --not-shown TEXT    it is for a log or a test: keep it off the list

The English text itself is the key. texts/list.json has each of them once, with the apps
that show it. Run tools/texts.py to regenerate it.
texts/notes.json is kept by hand: a note for translators where a text is unclear by
itself, and what looks like a text but isn't shown to anybody.

A part that changes stands as {name}. Two texts that differ only in how the code calls
that part are the same text.
"""

import argparse
import difflib
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
LIST, NOTES = "texts/list.json", "texts/notes.json"
# The app: its files. The host programs have no texts of their own but these: their logs stay English.
APPS = {
    "apple": r"(clients/apple|core/apple)/\w+\.swift$",
    "mac-host": r"hosts/mac/(HostMenu|Host|ShareEngine|Microphone)\.swift$",
    "windows-app": r"clients/windows/app/\w+(\.xaml)?(\.cs|\.xaml)$",
    "desktop": r"clients/windows/src/\w+\.rs$",  # The Windows, Linux and Deck viewer.
    "android": r"clients/android/src/main/java/.*\.kt$",
    "web": r"clients/web/web/(\w+\.js|index\.html)$",
    # What its other files say is for logs, reports, measurements and the terminal.
    "core": r"core/live/src/(ask|clip|dictate|ffi|history(/words)?|model|monitors|page|pair|recognize|shortcut|viewer|vouch)\.rs$",
    "panel": r"clients/icons/icons\.json$",
}
NOT = r"(?i)tests?\.\w+$|/tests?/|_test|shader|examples|fixture"


class Literal:
    """One string in the code: its text with each inserted part as {}, what the parts are
    called, where it is, and the code before it."""

    def __init__(self, text, parts, start, end, before, line):
        self.text, self.parts, self.start, self.end, self.before, self.line = text, parts, start, end, before, line
        self.marked = False
        self.empty = False
        self.one = None  # The same for one thing, where the text is for a number of them.


class Name(str):
    """The name of a part that the code gave for translators. Every other is guessed."""


def named(expression):
    """What a translator sees for an inserted part: `computer.title` is {title}."""
    if isinstance(expression, Name):
        return expression
    if re.match(r"Name(Of|At)\(", expression):
        return "name"
    whole = expression.split("??")[0].split("?:")[0]
    outer = re.sub(r'"[^"]*"|\([^()]*\)|%[^%]*$', " ", whole)
    words = [w for part in (outer, re.sub(r'"[^"]*"', " ", whole)) for w in re.findall(r"[A-Za-z_]\w*", part) if w not in ("self", "this", "it", "String", "Text", "Int", "ToString", "format", "to_string", "title", "toString", "short_name", "short", "NameAt")]
    if not words:
        words = ["title" if "title" in expression else "part"]
    word = re.sub(r"(?<=[a-z])(?=[A-Z])", "_", words[-1]).lower().strip("_")
    return {"computer": "name", "host": "name", "title": "name", "n": "number", "count": "number"}.get(word, word)


ESCAPES = {"n": "\n", "t": "\t", "r": "\r", "0": "\0", '"': '"', "'": "'", "\\": "\\", "$": "$", "`": "`"}


def literals(code, kind):
    """The strings of a Swift, C#, Kotlin, Rust or JavaScript file, without its comments."""
    out, i, n = [], 0, len(code)
    since = 0  # Where the code after the last string or comment starts.
    before = ""

    def skip(i):
        """Past the expression of an inserted part, which can have strings of its own."""
        depth = 1
        while i < n and depth:
            c = code[i]
            if c == '"' or (c in "'`" and kind == "js"):
                i += 1
                while i < n and code[i] != c:
                    if code[i] == "\\":
                        i += 1 if not (kind == "swift" and code[i + 1] == "(") else 0
                        if kind == "swift" and code[i + 1 : i + 2] == "(":
                            i = skip(i + 2) - 1
                    i += 1
            depth += (c in "({") - (c in ")}")
            i += 1
        return i

    while i < n:
        c = code[i]
        two = code[i : i + 2]
        if two == "//":
            i = code.find("\n", i)
            i = n if i < 0 else i
            continue
        if two == "/*":
            i = code.find("*/", i)
            i = n if i < 0 else i + 2
            continue
        if kind == "js" and c == "/" and re.search(r"[(,=:\[!&|?{};>]\s*$|\breturn\s*$", code[max(0, i - 20) : i]):
            m = re.compile(r"/(\\.|\[(\\.|[^\]\\])*\]|[^/\\\n])+/").match(code, i)
            if m:
                i = m.end()
                continue
        if c == "'" and kind != "js":  # A character, or a lifetime.
            m = re.compile(r"'(\\u\{?\w+\}?|\\.|[^'\\])'").match(code, i)
            i = m.end() if m else i + 1
            continue
        if not (c == '"' or (kind == "js" and c in "'`")):
            i += 1
            continue
        # What stands right before the quotes: $, @, r#, c, b.
        lead = re.search(r"([$@]+|\b[bc]?r#*|\b[bc]|#+)$", code[max(0, i - 6) : i])
        lead = lead[0] if lead else ""
        start = i - len(lead)
        raw = "r" in lead or "#" in lead
        quote = '"' * 3 if code[i : i + 3] == '"""' and kind != "rust" else c
        close = quote + "#" * lead.count("#")
        line = code.count("\n", 0, i) + 1
        before = (before + code[since:start])[-160:]
        i += len(quote)
        text, parts, inner = "", [], []
        while i < n and not code.startswith(close, i):
            ch = code[i]
            if ch == "\\" and not raw and "@" not in lead and not (kind in ("cs", "kotlin") and len(quote) == 3):
                nxt = code[i + 1]
                if kind == "swift" and nxt == "(":
                    end = skip(i + 2)
                    parts.append(code[i + 2 : end - 1])
                    inner.append((i + 2, parts[-1]))
                    text += "{}"
                    i = end
                elif nxt == "u":
                    m = re.compile(r"\\u\{?([0-9A-Fa-f]{1,6})\}?").match(code, i)
                    text += chr(int(m[1][:4] if "{" not in m[0] else m[1], 16))
                    i += 6 if "{" not in m[0] else len(m[0])
                elif nxt == "\n":  # Goes on in the next line.
                    i += 2
                    while i < n and code[i] in " \t\n":
                        i += 1
                else:
                    text += ESCAPES.get(nxt, nxt)
                    i += 2
                continue
            opened = (kind == "js" and quote == "`" or kind == "kotlin") and code.startswith("${", i) or kind == "cs" and "$" in lead and ch == "{" and code[i + 1] != "{"
            if opened:
                begin = i + (2 if ch == "$" else 1)
                end = skip(begin)
                parts.append(code[begin : end - 1])
                inner.append((begin, parts[-1]))
                text += "{}"
                i = end
            elif kind == "kotlin" and ch == "$" and (m := re.compile(r"\$([A-Za-z_]\w*)").match(code, i)):
                parts.append(m[1])
                text += "{}"
                i = m.end()
            elif kind == "rust" and ch == "{" and (m := re.compile(r"\{([a-z_]\w*)?(:[^{}]*)?\}").match(code, i)):
                parts.append(m[1] or "part")
                text += "{}"
                i = m.end()
            elif two in ("{{", "}}") and (kind == "rust" or "$" in lead):
                text += ch
                i += 2
            else:
                text += ch
                i += 1
        i += len(close)
        out.append(Literal(text, parts, start, i, before, line))
        for at, part in inner:  # A text can stand within a part: $"{address} · {T("Ready")}".
            for l in literals(part, kind):
                out.append(Literal(l.text, l.parts, at + l.start, at + l.end, l.before, line + code.count("\n", start, at) + l.line - 1))
        since, before = i, before + "§"
    return out


def without_tests(code):
    """A Rust file up to its tests."""
    return re.split(r"\n#\[cfg\((?:all\()?test\b[^\n]*\n(?:\s*#[^\n]*\n)*\s*(?:pub(?:\([a-z]+\))? )?mod \w+ \{", code)[0]


EXAMPLES = re.compile(r"^[ \t]*#if [^\n]*(?<![!\w])(?:FIXTURE|UI_TEST)\b")


def without_examples(code):
    """A Swift file with spaces for what only previews and tests have: every place stays the same."""
    lines, depth, inside = code.splitlines(keepends=True), 0, None
    for i, line in enumerate(lines):
        word = line.lstrip()
        if word.startswith("#if"):
            depth += 1
            if inside is None and EXAMPLES.match(line):
                inside = depth
        elif inside == depth and word.startswith(("#else", "#elseif", "#endif")):
            inside = None
        elif inside is not None:
            lines[i] = " " * (len(line) - 1) + "\n"
        if word.startswith("#endif"):
            depth -= 1
    return "".join(lines)


# A string in one of these is for a log, a file, a protocol or a developer.
UNSEEN = re.compile(
    r"(\b(e?print(ln)?|e?println|printf|fprintf|debugPrint|NSLog|os_log|logger?|log|assert\w*|debug_assert\w*|precondition\w*|fatalError|panic|unreachable|expect|unwrap_or_else|"
    r"with_context|context|bail|ensure|anyhow|error|warn|note|trace|debug|dlog|say|Regex|env|var|var_os|getenv|option_env|include_str|include_bytes|concat|querySelector\w*|getElementById|"
    r"createElement\w*|addEventListener|getContext|systemImage|systemName|named|forKey|string|integer|bool|object|contentsOfFile|DllImport|EntryPoint|LoadLibrary|"
    r"JsonPropertyName|GetProperty|TryGetProperty|get|has|set|postMessage|import|from|Selector|NSSelectorFromString|entity|entity_name|command|Command|arg|args|spawn|appendingPathComponent|join|"
    r"starts_with|ends_with|hasPrefix|hasSuffix|StartsWith|EndsWith|Contains|contains|strip_prefix|strip_suffix|split|find|Log|cfg|doc|deprecated|available)!?\s*\(|"
    r"\b(id|ident|identifier|systemImage|systemName|name|key|forKey|by|font|icon|glyph|d)\s*:|#\[|\bdoc\s*=|@available|\bcase|\bimport|==|!=)\s*(?:[&(!]*\s*)$"
)


def sentence(text):
    """Does this read like something for a person?"""
    t = re.sub(r"^(?:[‹+/]\s+)+", "", text.replace("{}", "0").strip())
    if not re.search(r"[A-Za-z]{2}", t) or re.search(r"[<>=_\\|]|;(?! [a-z])|::|\w/\w|^\W*(--|/|\.|#|@|http)|\\n", t.replace("Mb/s", "").replace("and/or", "")):
        return False
    if " " not in t:
        return bool(re.fullmatch(r"[A-Z][a-z’]{1,}(…|\.|\?|:)?|OK", t))
    if re.fullmatch(r"[A-Z][a-z’]{2,} \{\}[….?]?", text):  # "Remove {}?"
        return True
    words = re.findall(r"[A-Za-z’]+", t)
    return len(words) > 1 and bool(re.match(r"[A-Z0-9“‘–]", t)) and sum(w.islower() or w in ("I",) for w in words) * 2 >= len(words) - 1 or bool(re.search(r"[a-z]{2}[.?] [A-Z]", t))


KINDS = {".swift": "swift", ".cs": "cs", ".kt": "kotlin", ".rs": "rust", ".js": "js"}
SHOWN = r"Text|Content|Header|PlaceholderText|Title|Message|Label|Description|OnContent|OffContent|PrimaryButtonText|SecondaryButtonText|CloseButtonText|ToolTipService\.ToolTip|AutomationProperties\.(?:Name|HelpText)"


def unescape(text):
    for a, b in ("&quot;", '"'), ("&apos;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&#x2019;", "’"), ("&nbsp;", " "), ("&amp;", "&"):
        text = text.replace(a, b)
    return text


def markup(code, attributes):
    """The texts of a page layout: in the attributes that show one, and between the tags."""
    code = re.sub(r"<!--.*?-->|<script.*?</script>|<style.*?</style>", lambda m: re.sub(r"[^\n]", " ", m[0]), code, flags=re.S)
    for m in re.finditer(rf'[\s](?:{attributes})\s*=\s*"([^"{{][^"]*)"', code):
        yield Literal(unescape(m[1]), [], m.start(1), m.end(1), "", code.count("\n", 0, m.start(1)) + 1)
    for m in re.finditer(r"\{local:Tr Text='([^']+)'\}", code):
        l = Literal(unescape(m[1]), [], m.start(1), m.end(1), "", code.count("\n", 0, m.start(1)) + 1)
        l.marked = True
        yield l
    for m in re.finditer(r">([^<>{}]*[A-Za-z][^<>{}]*)<", code):
        text = re.sub(r"\s+", " ", unescape(m[1])).strip()
        yield Literal(text, [], m.start(1), m.end(1), "", code.count("\n", 0, m.start(1)) + 1)


def panel(code):
    """What clients/icons/icons.json names for every viewer. Its other fields are for us."""
    data, found = json.loads(code), []

    def walk(value, key=""):
        if isinstance(value, dict):
            for k, v in value.items():
                if k not in ("_", "why", "when", "note", "on", "id", "key", "icons", "bar", "devices", "header", "header_sample", "labels", "value", "viewBox") or k == "note" and key == "ssh":
                    walk(v, k)
        elif isinstance(value, list):
            for v in value[1 if key == "row" else 0 :]:
                walk(v, "row" if key in ("commands", "keyboard", "controller") else key)
        elif isinstance(value, str) and key != "row" or isinstance(value, str) and "--pair" not in value:
            found.append(value)

    walk(data)
    for text in found:
        at = code.find(json.dumps(text, ensure_ascii=False))
        yield Literal(re.sub(r"\{\w+\}", "{}", text), re.findall(r"\{(\w+)\}", text), at, at + len(text) + 2, "", code.count("\n", 0, max(at, 0)) + 1)


# How code marks a text for translation, right before the string.
MARKED = {".rs": r"\b(tr|listed)!\(\s*$", ".cs": r"\b[TF]\(\s*$", ".js": r"\b[TA]$", ".kt": r"(?<!\w)[TF]\(\s*$",
          ".swift": r"(?<!\w)T\(\s*$"}
COUNTED = {".rs": r"\bcount!\([^§]*,\s*$", ".cs": r"\bN\([^§]*,\s*$", ".js": r"\bN\([^§]*,\s*A$",
           ".kt": r"(?<!\w)N\([^§]*,\s*$", ".swift": r"(?<!\w)N\([^§]*,\s*$"}
# Every text of these is marked, and the check asks for it.
DONE = r"(clients/(windows/(app|src)|web/web|android/src/main|apple)|core/apple|hosts/mac|core/live/src)/(?!scicons)"


def texts_of(path, code):
    """The strings of one file that a person reads, as far as one can tell by looking."""
    suffix = Path(path).suffix
    if suffix == ".json":
        return list(panel(code))
    if suffix == ".xaml":
        found = markup(code, SHOWN)
    elif suffix == ".html":
        found = list(markup(code, "title|placeholder|aria-label|alt"))
        for l in found:  # say.js looks through the page.
            l.marked = sentence(l.text)
    else:
        found = literals({".rs": without_tests, ".swift": without_examples}.get(suffix, str)(code), KINDS[suffix])
        found = [l for l in found if not (m := UNSEEN.search(l.before)) or suffix == ".js" and m[0].startswith("note")]
    marked, counted = re.compile(MARKED.get(suffix, "(?!)")), re.compile(COUNTED.get(suffix, "(?!)"))
    out, one, lines = [], None, code.split("\n")
    for l in found:
        if lines[l.line - 1].rstrip().endswith("// English"):  # Compared, a path or made up for a picture.
            continue
        # T is for a text without parts in these: a person would read "{name}".
        l.empty = suffix in (".kt", ".cs") and bool(re.search(r"\bT\(\s*$", l.before) and re.search(r"\{\w+\}", l.text))
        l.marked = l.marked or bool(one or counted.search(l.before) or marked.search(l.before))
        if l.marked and suffix == ".rs":
            l.parts = [Name(p) for p in l.parts]
        elif l.marked and suffix == ".kt":  # The parts of a marked one are named in it, and given after it.
            l.parts, l.text = [Name(p) for p in re.findall(r"\{(\w+)\}", l.text)], shape(l.text)
        if not one and counted.search(l.before):  # The text for one, and next the one for more.
            one = l
        elif one:
            l.one, one = spelled(one.text, one.parts), None
            out.append(l)
        elif l.marked or sentence(l.text) or suffix == ".xaml" and re.search("[A-Za-z]{2}", l.text):
            out.append(l)
    return out


def files(root=ROOT):
    listed = subprocess.check_output(["git", "ls-files", "--cached", "--others", "--exclude-standard", "clients", "core", "hosts/mac"], cwd=root, text=True).splitlines()
    for app, pattern in APPS.items():
        for f in sorted(set(listed)):
            if re.match(pattern, f) and not re.search(NOT, f) and (root / f).exists():
                yield app, f


def notes(root=ROOT):
    path = root / NOTES
    return json.loads(path.read_text()) if path.exists() else {"notes": {}, "not shown": []}


def shape(text):
    return re.sub(r"\{\w*\}", "{}", text)


def spelled(text, parts):
    """With its parts named, each by a name of its own."""
    used = []
    for part in parts:
        name = base = named(part) if part else "part"
        i = 2
        while name in used:
            name, i = f"{base}{i}", i + 1
        used.append(name)
    names = iter(used)
    return re.sub(r"\{\}", lambda _: "{" + next(names, "part") + "}", text)


def collect(root=ROOT):
    """{shape: {"text", "apps", "at"}} of everything shown."""
    hidden, found = {shape(t) for t in notes(root)["not shown"]}, {}
    for app, f in files(root):
        for l in texts_of(f, (root / f).read_text()):
            if l.text in hidden and not l.marked:
                continue
            one = found.setdefault(l.text, {"names": [], "apps": set(), "at": []})
            one["names"].append(spelled(l.text, l.parts))
            if l.parts and isinstance(l.parts[0], Name):
                one["given"] = one["names"][-1]
            if l.one:
                one["one"] = l.one
            one["apps"].add(app)
            one["at"].append((f, l.line))
            if l.empty:
                one["empty"] = (f, l.line)
            if re.match(DONE, f) and not l.marked and l.text != "Laminar" and "PanelItems" not in f:  # Made from icons.json, whose texts are looked up where they show.
                one["bare"] = (f, l.line)
    for key, one in found.items():
        # The names most of them use, and a real one before {part}.
        one["text"] = one.get("given") or min(set(one["names"]), key=lambda t: ("{part" in t, -one["names"].count(t), t))
    return found


def listed(found, said):
    """The file as it should be: one text a line, so that two branches rarely meet in one."""
    by = {shape(k): v for k, v in said["notes"].items()}
    lines = []
    for key in sorted(found, key=lambda k: (k.lower(), k)):
        one = {"text": found[key]["text"]} | ({"one": found[key]["one"]} if "one" in found[key] else {}) | {"apps": sorted(found[key]["apps"])} | ({"note": by[key]} if key in by else {})
        lines.append(" " + json.dumps(one, ensure_ascii=False))
    return "[\n" + ",\n".join(lines) + "\n]\n"


def plain(text):
    """For comparing: without case, punctuation and the straight kind of apostrophe."""
    return re.sub(r"[^\w{} ]", "", shape(text).lower().replace("’", "").replace("'", "")).replace(" pc", " mac").strip()


def alike(found, only=None):
    """Pairs that differ too little to be meant: only in case or punctuation, or in a word of a long one."""
    keys, pairs = sorted(found), []
    simple = {k: plain(k) for k in keys}
    for i, a in enumerate(keys):
        for b in keys[i + 1 :]:
            if only is not None and a not in only and b not in only:
                continue
            x, y = simple[a], simple[b]
            if x == y:
                if shape(a).rstrip(".…:") != shape(b).rstrip(".…:"):
                    pairs.append((a, b))
            elif min(len(x), len(y)) > 24 and abs(len(x) - len(y)) < 12 and difflib.SequenceMatcher(None, x, y).quick_ratio() > 0.9 and difflib.SequenceMatcher(None, x, y).ratio() > 0.9:
                pairs.append((a, b))
    return pairs


def straight(found):
    return [k for k in found if re.search(r"[\w}]'\w", k)]


def news(found, root=ROOT):
    """What changes in the list, for whoever merges: the new texts, and which nearly match another."""
    path = root / LIST
    old = {shape(t["text"]): t["text"] for t in json.loads(path.read_text())} if path.exists() else {}
    new = set(found) - set(old)
    out = [f"new text: {found[k]['text']}" for k in sorted(new)] + [f"text gone: {old[k]}" for k in sorted(set(old) - set(found))]
    for a, b in alike(found, new):
        a, b = (a, b) if a in new else (b, a)
        out.append(f"nearly the same: {found[a]['text']} / {found[b]['text']}")
    return out


def problems(root=ROOT):
    found, out = collect(root), []
    for k in straight(found):
        f, line = found[k]["at"][0]
        right = re.sub(r"(?<=[\w}])'(?=\w)", "’", found[k]["text"])
        out.append(f"{f}:{line} has a straight apostrophe. Write it with ’: {right}")
    for one in found.values():
        if "empty" in one:
            f, line = one["empty"]
            out.append(f"{f}:{line} has a part without its value, so it needs F and the value after it: {one['text']}")
        if "bare" in one:
            f, line = one["bare"]
            out.append(f"{f}:{line} isn't marked for translation: {one['text']}")
    return out


def forms(language):
    """Which form each number of things takes there, by Unicode's rules for whole numbers: 1 one,
    f few, m many, o other. For 0 to 99, then 100 to 199, which stand for all larger numbers."""

    def slavic(n):
        return "f" if n % 10 in (2, 3, 4) and n % 100 not in (12, 13, 14) else "m"

    rule = {
        **dict.fromkeys(("ja", "zh", "ko", "vi", "th", "id", "ms"), lambda n: "o"),
        **dict.fromkeys(("fr", "pt", "hi"), lambda n: "1" if n < 2 else "o"),
        **dict.fromkeys(("ru", "uk", "be"), lambda n: "1" if n % 10 == 1 and n % 100 != 11 else slavic(n)),
        "pl": lambda n: "1" if n == 1 else slavic(n),
        **dict.fromkeys(("cs", "sk"), lambda n: "1" if n == 1 else "f" if n in (2, 3, 4) else "o"),
    }.get(re.split("[-_]", language)[0], lambda n: "1" if n == 1 else "o")
    return "".join(map(rule, range(200)))


def numbered(text, names):
    """A text as an app reads it, with {0} for the first part of the English."""
    return re.sub(r"\{(\w+)\}", lambda m: "{%d}" % names.index(m[1]), text)


def made_up(root=ROOT):
    """A language to look at every page with: accents, a third longer, and in brackets. What shows
    without brackets isn't translated, and one within another was put together from pieces."""

    def odd(text):
        text = "".join(p if p[:1] == "{" else p.translate(str.maketrans("aeiouAEIOUcnsy", "åéïöüÅÉÏÖÜçñšý")) for p in re.split(r"(\{\w+\})", text))
        longer = " ".join(["ẋẋẋẋ"] * -(-len(text) // 15))
        return f"[{text} {longer}]"

    texts = {}
    for key, one in collect(root).items():
        names = re.findall(r"\{(\w+)\}", one["text"])
        many = numbered(odd(one["text"]), names)
        texts[key] = {"one": numbered(odd(one["one"]), names), "other": many} if "one" in one else many
    return json.dumps({"forms": forms("en"), "decimal": ",", "texts": texts}, ensure_ascii=False, indent=0)


def change(old, new, root=ROOT):
    """In every app at once. Parts are named as in the list and keep each file's own code."""
    key, names = shape(old), re.findall(r"\{(\w+)\}", old)
    wanted = re.findall(r"\{(\w+)\}", new)
    if set(wanted) - set(names):
        sys.exit(f"{old} has no part called {', '.join(sorted(set(wanted) - set(names)))}")
    count = 0
    for _, f in files(root):
        code, edits = (root / f).read_text(), []
        for l in texts_of(f, code):
            if l.text != key:
                continue
            source = code[l.start : l.end]
            if Path(f).suffix in (".xaml", ".html"):
                pieces = [source]
            else:
                pieces = parts_in(source, Path(f).suffix)
            if len(pieces) != 2 * len(names) + 1 and names:
                print(f"{f}:{l.line} is built in a way of its own, change it by hand")
                continue
            quote = re.match(r'[$@brc#]*("""|["\'`])', source)
            lead, tail = (quote[0], source[len(source) - len(quote[1]) - quote[0].count("#") :]) if quote else ("", "")
            have = dict(zip(names, pieces[1::2]))
            body = "".join(p if i % 2 == 0 else have[p] for i, p in enumerate(re.split(r"\{(\w+)\}", new)))
            edits.append((l.start, l.end, lead + (body if have or not quote else body.replace(quote[1], "\\" + quote[1])) + tail))
        for start, end, text in sorted(edits, reverse=True):
            code = code[:start] + text + code[end:]
        if edits:
            (root / f).write_text(code)
            count += len(edits)
            print(f"{f}: {len(edits)}")
    return count


def parts_in(source, suffix):
    """A string's code, cut into text, part, text, part, …, text."""
    begin = {".swift": "\\(", ".cs": "{", ".rs": "{", ".kt": "$", ".js": "${", ".json": "{"}[suffix]
    out, i, last = [], 0, 0
    while (i := source.find(begin, i)) >= 0:
        depth, j = 0, i
        if suffix == ".kt" and source[i + 1] != "{":
            j = re.compile(r"\$\w+").match(source, i).end()
        else:
            while True:
                depth += (source[j] in "({") - (source[j] in ")}")
                j += 1
                if not depth and source[j - 1] in ")}":
                    break
        out += [source[last:i], source[i:j]]
        i = last = j
    return out + [source[last:]]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--alike", action="store_true")
    parser.add_argument("--find", metavar="WORDS")
    parser.add_argument("--change", nargs=2, metavar=("OLD", "NEW"))
    parser.add_argument("--not-shown", metavar="TEXT")
    parser.add_argument("--made-up", metavar="FILE", help="write a made-up language for looking at the pages")
    args = parser.parse_args()
    if args.made_up:
        Path(args.made_up).write_text(made_up())
        return 0
    if args.check:
        said = problems()
        print("\n".join(said) or "nothing is wrong")
        return 1 if said else 0
    if args.alike:
        found = collect()
        for a, b in alike(found):
            print(*(f"{found[k]['text']}   ({', '.join(sorted(found[k]['apps']))})" for k in (a, b)), "", sep="\n")
        return 0
    if args.find:
        for k, one in sorted(collect().items()):
            if args.find.lower() in one["text"].lower():
                print(one["text"], *(f"    {f}:{line}" for f, line in one["at"]), sep="\n")
        return 0
    if args.change and not change(*args.change):
        sys.exit("no app has that text. tools/texts.py --find WORDS shows how it is spelled")
    if args.not_shown:
        said = notes()
        said["not shown"] = sorted({*said["not shown"], args.not_shown})
        (ROOT / NOTES).write_text(json.dumps(said, ensure_ascii=False, indent=1) + "\n")
    found = collect()
    for line in news(found):
        print(line)
    (ROOT / LIST).write_text(listed(found, notes()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
