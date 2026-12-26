#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["markdown==3.7"]
# ///
"""Builds the website: ./build.py writes it to www/, ./build.py FOLDER somewhere else.

The homepage comes from home.py. The other pages are rendered as HTML from content/.
"""
import datetime, html, json, os, pathlib, re, shutil, sys

import markdown

BASE = "https://laminardesktop.org"  # the one place that knows the address
REPO = "https://github.com/anantn/laminar"
WHEN = os.environ.get("WHEN", "later")  # "later" shows the downloads. "now" is the page from before there were any
PICTURES = [pathlib.Path(p) for p in os.environ.get("PICTURES", "").split(":") if p]  # more folders with pictures, for a private look at ones that nobody has approved yet
VERSION = "0.13"  # the buttons lead to this version's files, so it changes with every release
FILES = {"mac": f"Laminar-{VERSION}.dmg", "windows": f"Laminar-{VERSION}-Setup.exe", "linux": f"laminar-host_{VERSION}_amd64.deb",
         "arch": f"laminar-host-{VERSION}-1-x86_64.pkg.tar.zst", "archviewer": f"laminar-viewer-{VERSION}-1-x86_64.pkg.tar.zst",
         "flatpak": "Laminar.flatpakref"}  # names the source that updates come from. Never link the github.io copy: it redirects over plain http, and this file carries the key
ORDER = ["index", "security", "privacy", "terms"]

here = pathlib.Path(__file__).resolve().parent
esc = html.escape


def only(text, when):
    """Keeps {{now: ...}} or {{later: ...}}, whichever WHEN says."""
    out, at = "", 0
    while m := re.compile(r"\{\{(now|later):").search(text, at):
        i, depth = m.end(), 1
        while depth:
            n = re.compile(r"\{\{|\}\}").search(text, i)
            depth += 1 if n[0] == "{{" else -1
            i = n.end()
        out += text[at:m.start()] + (text[m.end():i - 2].strip() if m[1] == when else "")
        at = i
    return out + text[at:]


def files(text):
    """Keep file names in links, labels and shell commands in sync."""
    text = re.sub(r"\{\{filename (\w+)\}\}", lambda m: FILES[m[1]], text)

    def address(match):
        kind = match[1]
        root = f"{BASE}/flatpak" if kind == "flatpak" else f"{REPO}/releases/latest/download"
        return f"{root}/{FILES[kind]}"

    return re.sub(r"\{\{file (\w+)\}\}", address, text)


class Page:
    def __init__(self, slug):
        head, _, self.body = files(only((here / "content" / f"{slug}.md").read_text(), WHEN)).removeprefix("---\n").partition("\n---\n")
        self.meta = dict(line.split(": ", 1) for line in head.splitlines())
        self.slug = slug
        self.path = "" if slug == "index" else slug + "/"
        self.url = f"{BASE}/{self.path}"
        self.up = "../" * self.path.count("/")
        self.body = re.sub(r"\n{3,}", "\n\n", self.body).strip().replace("{{base}}", BASE)

    def __getattr__(self, name):
        try:
            return self.__dict__["meta"][name]
        except KeyError:
            raise AttributeError(name)


pages = [Page(s) for s in ORDER]
found = {str(p.relative_to(here / "content").with_suffix("")) for p in (here / "content").rglob("*.md")}
assert found == set(ORDER), found ^ set(ORDER)
mark = (here / "home/mark.svg").read_text()


def day(iso):
    d = datetime.date.fromisoformat(iso)
    return f"{d:%B} {d.day}, {d.year}"


def render(page):
    out = markdown.markdown(page.body, extensions=["tables", "fenced_code", "attr_list", "sane_lists", "toc"],
                            extension_configs={"toc": {"permalink": False}})
    # The label of a cell, for tables that turn into lists on a phone.
    def table(m):
        heads = [re.sub(r"<[^>]+>", "", h).strip() for h in re.findall(r"<th[^>]*>(.*?)</th>", m[0], re.S)]
        def row(r):
            i = iter(range(99))
            return re.sub(r"<td([^>]*)>", lambda c: f'<td{c[1]} data-l="{esc(heads[k]) if (k := next(i)) < len(heads) else ""}">', r[0])
        t = re.sub(r"<tr>.*?</tr>", row, m[0], flags=re.S)
        if not any(heads):
            return re.sub(r"<thead>.*?</thead>", "", t, flags=re.S).replace("<table>", '<table class="pairs">')
        return f'<div class="scroll" tabindex="0" role="region" aria-label="Table"><table class="c{len(heads)}">{t[7:]}</div>'
    out = re.sub(r"<table>.*?</table>", table, out, flags=re.S)
    # Every h2 opens a section, so that a section can be laid out as one thing.
    parts = re.split(r"(?=<h2)", out)
    sections = []
    for part in parts[1:]:
        sections.append(f'<section class="plain">{part}</section>')
    return parts[0], "\n".join(sections)


def ld(page):
    data = {"@context": "https://schema.org", "@type": "TechArticle", "headline": page.title, "url": page.url,
            "description": page.description, "dateModified": page.updated, "image": f"{BASE}/static/card.jpg",
            "publisher": {"@type": "Organization", "name": "Laminar", "url": BASE + "/"}}
    return json.dumps(data, ensure_ascii=False)


def brand(up, location):
    logo = mark.replace("lwlive", f"lw{location}")
    return (f'<a class="brand" href="{up or "./"}" aria-label="Laminar home">'
            f'{logo}<span>Laminar</span></a>')


def header(up=""):
    return (f'<header class="bar">{brand(up, "top")}<nav aria-label="Main">'
            f'<a href="{up}#features">Features</a><a href="{up}#start">Install</a>'
            f'<a class="git" href="{REPO}" aria-label="GitHub">{home.CAT}<span>GitHub</span></a></nav></header>')


def footer(up=""):
    return (f'<footer class="foot"><div>{brand(up, "foot")}</div>'
            f'<ul><li><a href="{up}privacy/">Privacy</a></li><li><a href="{up}terms/">Terms</a></li>'
            '<li><a href="mailto:hello@laminardesktop.org">Contact</a></li>'
            f'<li><a href="{REPO}/security/advisories/new">Report a security issue</a></li></ul></footer>')


def main(page):
    top, rest = render(page)
    h1, _, lead = top.partition("</h1>")
    return (f'<main class="doc"><div class="top">{h1}</h1><p class="date">Updated <time datetime="{page.updated}">{day(page.updated)}</time>.'
            f'</p></div><div class="lead">{lead}</div>{rest}</main>')


def document(page):
    title = page.title if "Laminar" in page.title else f"{page.title} | Laminar"
    s = page.up + "static/"
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)}</title>
<meta name="description" content="{esc(page.description)}">
<link rel="canonical" href="{page.url}">
<meta property="og:type" content="article">
<meta property="og:site_name" content="Laminar">
<meta property="og:title" content="{esc(page.title)}">
<meta property="og:description" content="{esc(page.description)}">
<meta property="og:url" content="{page.url}">
<meta property="og:image" content="{BASE}/static/card.jpg">
<meta property="og:image:alt" content="Laminar. {home.SHARE}">
<meta name="twitter:card" content="summary_large_image">
<meta name="theme-color" content="#080b12">
<meta name="color-scheme" content="dark">
<link rel="icon" href="{s}favicon.ico" sizes="any">
<link rel="icon" type="image/png" sizes="32x32" href="{s}favicon-32.png">
<link rel="apple-touch-icon" href="{s}apple-touch-icon-180.png">
<link rel="preload" as="font" type="font/woff2" href="{page.up}media/sans.woff2" crossorigin>
<link rel="stylesheet" href="{s}site.css">
<link rel="stylesheet" href="{s}navigation.css">
<script type="application/ld+json">{ld(page)}</script>
</head>
<body>
<a class="skip" href="#content">Skip to the text</a>
{header(page.up)}
<div id="content">{main(page)}</div>
{footer(page.up)}
<script src="{s}site.js" defer></script>
</body>
</html>
"""


ROBOTS = f"""# Search engines and AI assistants are welcome, for search, for answers and for training.
User-agent: *
Content-Signal: search=yes, ai-input=yes, ai-train=yes
Allow: /

Sitemap: {BASE}/sitemap.xml
"""


def site(out):
    for p in pages:
        f = out / p.path / "index.html"
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(document(p) if p.slug != "index" else home.page())
    # Preserve incoming bookmarks, including old /install/#... deep links.
    for path, target, title in (("install", "start", "Install Laminar"),
                                ("testflight", "testflight", "Join the TestFlight waitlist")):
        (out / path).mkdir()
        (out / path / "index.html").write_text(f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="robots" content="noindex">
<meta http-equiv="refresh" content="0; url=../#{target}">
<title>{title}</title></head>
<body><a href="../#{target}">{title}</a></body></html>
""")
    (out / "robots.txt").write_text(ROBOTS)
    (out / ".nojekyll").write_text("")
    (out / "sitemap.xml").write_text('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        + "".join(f"<url><loc>{p.url}</loc><lastmod>{p.updated}</lastmod></url>\n" for p in pages) + "</urlset>\n")
    lost = Page("index")
    lost.meta |= {"title": "This page doesn’t exist", "description": "This page doesn’t exist."}
    lost.slug, lost.body = "404", "# This page doesn’t exist\n\nIt may have moved. [Go to the home page](/)."
    # A 404 can be served at any depth.
    lost.up = "/"
    text = re.sub(r'<link rel="canonical"[^>]*>\n', "", document(lost))
    (out / "404.html").write_text(re.sub(r'<p class="date">.*?</p>', "", text).replace("</title>", '</title>\n<meta name="robots" content="noindex">'))


if __name__ == "__main__":
    import home
    out = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else here / "www"
    shutil.rmtree(out, ignore_errors=True)
    shutil.copytree(here / "static", out / "static")
    site(out)
    home.files(out)
    assert not (out / "flatpak").exists(), "that address belongs to the source that Flatpak updates from"
    print(out, sum(1 for f in out.rglob("*") if f.is_file()), "files")
