"""The home page, from home/. home.html is its text, devices.py places the screens and icons.py the marks of the platforms."""
import hashlib, json, re, shutil, __main__ as site
from html import escape as esc
import importlib.util


def beside(name):
    s = importlib.util.spec_from_file_location(name, site.here / "home" / f"{name}.py"); m = importlib.util.module_from_spec(s); s.loader.exec_module(m)
    return m


devices, icons = beside("devices"), beside("icons")

here, REPO = site.here / "home", site.REPO
TITLE = "Laminar: free, open source remote desktop for work and games"
SHARE = "Laminar: remote desktop and game streaming"
PICTURE = "Laminar. Your desktop, on every screen. Control Mac, Windows, and Linux from iPhone, iPad, Apple TV, Android, Steam Deck, Mac, and PC."
DESCRIPTION = "Free and open source. Control your Mac, Windows PC, or Linux computer from an iPhone, iPad, Android phone, Apple TV, Steam Deck, another computer, or a browser. Work, play games, or answer a coding agent."
DOCS = f"{REPO}/blob/main/docs"
APPLE_BUILD = f"{DOCS}/build.md#on-your-iphone-ipad-or-apple-tv"
ANDROID_BUILD = f"{DOCS}/build.md#on-your-android-phone-or-tablet"
BROWSER = f"{DOCS}/connecting.md#in-a-browser"


def find(name):
    """A picture, recording or font by its file name. What isn't there is left out of the page."""
    return next((d / name for d in [site.here / "media", *site.PICTURES] if (d / name).exists()), None)


CAT = '<svg viewBox="0 0 16 16" width="20" height="20" fill="currentColor" aria-hidden="true"><path d="M8 0c4.42 0 8 3.58 8 8a8.013 8.013 0 0 1-5.45 7.59c-.4.08-.55-.17-.55-.38 0-.27.01-1.13.01-2.2 0-.75-.25-1.23-.54-1.48 1.78-.2 3.65-.88 3.65-3.95 0-.88-.31-1.59-.82-2.15.08-.2.36-1.02-.08-2.12 0 0-.67-.22-2.2.82-.64-.18-1.32-.27-2-.27-.68 0-1.36.09-2 .27-1.53-1.03-2.2-.82-2.2-.82-.44 1.1-.16 1.92-.08 2.12-.51.56-.82 1.28-.82 2.15 0 3.06 1.86 3.75 3.64 3.95-.23.2-.44.55-.51 1.07-.46.21-1.61.55-2.33-.66-.15-.24-.6-.83-1.23-.82-.67.01-.27.38.01.53.34.19.73.9.82 1.13.16.45.68 1.31 2.69.94 0 .67.01 1.3.01 1.49 0 .21-.15.45-.55.38A7.995 7.995 0 0 1 0 8c0-4.42 3.58-8 8-8Z"/></svg>'


def still(name, w, h, alt):
    return f'<img src="media/{name}.webp" loading="lazy" width="{w}" height="{h}" alt="{esc(alt)}">' if find(name + ".webp") else ""


def demo(name, alt):
    return (f'<video muted playsinline loop preload="none" width="1520" height="950" '
            f'poster="media/{name}.jpg" data-src="media/{name}.mp4" aria-label="{esc(alt)}"></video>')


def main_button():
    """The download for the visitor's own system, which home.js fills in. Until there are downloads it leads to the code."""
    return f'<a class="button" id="main" href="{REPO}">{CAT}Get it on GitHub</a>' if site.WHEN == "now" else '<a class="button" id="main" href="#start">Download Laminar</a><a class="other" href="#start">All platforms</a>'


APP_STORE = "https://apps.apple.com/app/id6852198796"
TESTFLIGHT = "https://testflight.apple.com/join/gZu9yyCe"
ANDROID_TEST = "https://groups.google.com/g/laminar-testers/about"
ANDROID_APP = "https://play.google.com/apps/testing/com.dreambard.laminar"  # opens only for members of the group
DOWNLOAD = ('<svg class="dl" viewBox="0 0 20 20" width="18" height="18" aria-hidden="true" fill="none" '
            'stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">'
            '<path d="M10 2v10m-4-4 4 4 4-4M3 13v4h14v-4"/></svg>')


def runs():
    """Link the platform marks to the right download or setup instructions."""
    targets = ["#mac", "#windows", "#linux", "#ios", "#android", "#appletv", "#deck", BROWSER]
    if site.WHEN == "now":
        targets = ["#start", "#start", "#start", "#ios", ANDROID_TEST, "#appletv", "#start", BROWSER]
    notes = {"#ios": "On the App Store", "#appletv": "On TestFlight", ANDROID_TEST: "Join the open beta", "#android": "Join the open beta"}
    links = []
    for (name, icon), href in zip(icons.RUNS, targets, strict=True):
        note = f"<small>{notes[href]}</small>" if href in notes else ""
        links.append(f'<li><a href="{href}">{icon}<span>{esc(name)}{note}</span></a></li>')
    return '<ul class="runs" aria-label="Runs on">' + "".join(links) + "</ul>"


def choice(key, name, icon, role, spec, link, label):
    mark = DOWNLOAD if link.startswith("{{file ") else ""
    return (f'<li id="{key}" data-for="{key}">{icon}<div><h3>{esc(name)}</h3>'
            f'<span class="role">{role}</span><p>{spec}</p></div>'
            f'<a class="choose" href="{link}" aria-label="{label} for {esc(name)}">{mark}{label}</a></li>')


def linux():
    """One package for each family, with host and viewer. The Flatpak is the viewer alone."""
    kinds = [('Ubuntu 24.04 or Debian 13 or newer · 64-bit Intel or AMD<br>Double-click the file to install it.<br>'
              'Or, <a href="{{file flatpak}}">get only the viewer</a>.', "{{file linux}}", "Download .deb", "Ubuntu and Debian"),
             ("Arch and Omarchy · 64-bit Intel or AMD<br>Install with <code>sudo pacman -U</code>.",
              "{{file arch}}", "Download .pkg", "Arch and Omarchy")]
    return (f'<li id="linux" class="many" data-for="linux">{icons.LINUX}<div><h3>Linux</h3><span class="role">Host and viewer</span></div>'
            + "".join(f'<p>{spec}</p><a class="choose" href="{link}" aria-label="{label}, Laminar for {who}">{DOWNLOAD}{label}</a>'
                      for spec, link, label, who in kinds)
            + "<p>To share the computer, open Laminar and turn on “Share this computer”.</p></li>")


def android():
    """Google's closed test needs two pages in order, so each has a button with its number."""
    steps = [(ANDROID_TEST, "1. Join the group"), (ANDROID_APP, "2. Open the test page")]
    return (f'<li id="android" class="steps" data-for="android">{icons.ANDROID}<div><h3>Android</h3><span class="role">Viewer</span>'
            "<p>Android 11 or newer · 64-bit ARM<br>"
            "Use your Play Store Google account in both steps.</p></div><div class=\"pair\">"
            + "".join(f'<a class="choose" href="{link}" aria-label="Step {label} for Laminar on Android">{label}</a>' for link, label in steps)
            + "</div><div class=\"after\"><p>After joining, come back here for step 2. On the test page, tap “Become a tester”, then install Laminar from the Google Play link.</p><p>"
            "Not found, or can’t download? Check the account, then try again later. Google can take several hours.<br>"
            f'Or, <a href="{ANDROID_BUILD}">build it yourself</a>.</p></div></li>')


def gets():
    """The downloads."""
    ios = choice("ios", "iPhone and iPad", icons.APPLE, "Viewer",
                 f'iOS or iPadOS 26 or later<br>Or, <a href="{APPLE_BUILD}">build it yourself</a>.',
                 APP_STORE, "Get it on the App Store")
    tv = choice("appletv", "Apple TV", icons.APPLE, "Viewer",
                "tvOS 26 or later<br>Join TestFlight on your iPhone or iPad first.<br>"
                f'Or, <a href="{APPLE_BUILD}">build it yourself</a>.',
                TESTFLIGHT, "Get it on TestFlight")
    ios = ios.replace("<h3>", '<h3 id="testflight">', 1)  # an old address of this entry
    if site.WHEN == "now":
        return f'<ul class="gets">{ios}{tv}</ul>'
    computers = [
        choice("mac", "Mac", icons.APPLE, "Host and viewer", "Apple silicon · macOS 26 or later", "{{file mac}}", "Download .dmg"),
        choice("windows", "Windows", icons.WINDOWS, "Host and viewer",
               "Windows 11 · 64-bit Intel or AMD",
               "{{file windows}}", "Download .exe"),
        linux(),
    ]
    viewers = [
        ios,
        android(),
        tv,
        choice("deck", "Steam Deck", icons.DECK, "Viewer", "Install the Flatpak in Desktop Mode.<br>It’s also the viewer for other Linux computers.",
               "{{file flatpak}}", "Get Flatpak"),
    ]
    # Below the desktop apps where there are two columns, last of all where there is one: home.css joins it to the panel above it.
    browser = choice("browser", "Browser", icons.BROWSER, "Viewer",
                     "Use <a href='https://tailscale.com'>Tailscale</a> on both devices.",
                     BROWSER, "Browser setup")

    def group(title, rows):
        return f'<div><h3 class="groupname">{title}</h3><ul class="gets">{"".join(rows)}</ul></div>'

    return ('<div class="platformlist">' + group("Desktop apps", computers)
            + group("Other viewers", viewers) + f'<div class="joined"><ul class="gets">{browser}</ul></div></div>')


def ld():
    app = {"@type": "SoftwareApplication", "name": "Laminar", "url": site.BASE + "/", "description": DESCRIPTION,
           "applicationCategory": "UtilitiesApplication", "applicationSubCategory": "Remote desktop and game streaming",
           "operatingSystem": "macOS, Windows, Linux, iOS, iPadOS, tvOS, Android, SteamOS",
           "license": "https://www.apache.org/licenses/LICENSE-2.0", "isAccessibleForFree": True,
           "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"}, "sameAs": [REPO],
           "image": f"{site.BASE}/static/icon-512.png",
           "featureList": ["Mac, Windows and Linux desktops on phones, tablets, TVs, handhelds and other computers",
                           "Crisp text and smooth video on one screen, without modes to pick",
                           "Dictation recognized on your own computer", "Microphone, clipboard, files, sound and controllers",
                           "Pairing with four digits, no account", "End-to-end encryption"],
           "softwareHelp": f"{site.BASE}/#start"}
    if site.WHEN == "later":
        app["downloadUrl"] = f"{site.BASE}/#start"
    return json.dumps({"@context": "https://schema.org", **app}, ensure_ascii=False)


def body():
    t = site.only((here / "home.html").read_text(), site.WHEN)
    t = re.sub(r"\{\{real (\S+) (?:film=(\S+) )?(.*?)\}\}", lambda m: devices.real(m[1], esc(m[3]), m[2] or ""), t)
    t = re.sub(r"\{\{demo (\S+) (.+?)\}\}", lambda m: demo(*m.groups()), t)
    t = re.sub(r"\{\{still (\S+) (\d+) (\d+) (.+?)\}\}", lambda m: still(*m.groups()), t)
    t = re.sub(r"\{\{screen (\S+) (\S+) (\d+) (\d+) (.+?)\}\}", lambda m: devices.screen(*m.groups()[:4], esc(m[5])), t)
    parts = {"header": site.header, "main": main_button, "gets": gets, "runs": runs, "foot": site.footer,
             "build": lambda: f"{DOCS}/build.md", "applebuild": lambda: APPLE_BUILD}
    return site.files(re.sub(r"\{\{(\w+)\}\}", lambda m: parts[m[1]](), t))


def page():
    ver = lambda name: name + "?" + hashlib.sha256((here / name).read_bytes()).hexdigest()[:8]
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{esc(TITLE)}</title>
<meta name="description" content="{esc(DESCRIPTION)}">
<meta name="theme-color" content="#080b12">
<meta name="color-scheme" content="dark">
<link rel="canonical" href="{site.BASE}/">
<meta property="og:type" content="website"><meta property="og:site_name" content="Laminar">
<meta property="og:title" content="{esc(SHARE)}"><meta property="og:description" content="{esc(DESCRIPTION)}">
<meta property="og:url" content="{site.BASE}/"><meta property="og:image" content="{site.BASE}/static/preview.jpg">
<meta property="og:image:width" content="1800"><meta property="og:image:height" content="945"><meta property="og:image:alt" content="{esc(PICTURE)}">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="static/favicon.ico" sizes="any">
<link rel="icon" type="image/png" sizes="32x32" href="static/favicon-32.png">
<link rel="apple-touch-icon" href="static/apple-touch-icon-180.png">
<link rel="preload" href="media/sans.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="{ver("home.css")}">
<link rel="stylesheet" href="static/navigation.css">
<script type="application/ld+json">{ld()}</script>
</head>
<body class="home">
<a class="skip" href="#content">Skip to the text</a>
{body()}
<script src="{ver("home.js")}"></script>
</body>
</html>
"""


def files(out):
    """What the home page names, and nothing else."""
    for name in ("home.css", "home.js"):
        shutil.copy(here / name, out / name)
    (out / "media").mkdir()
    for name in sorted(set(re.findall(r"media/([\w.-]+)", (out / "index.html").read_text() + (here / "home.css").read_text() + (site.here / "static/site.css").read_text()))):
        shutil.copy(find(name), out / "media" / name)
