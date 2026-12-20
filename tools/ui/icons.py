#!/usr/bin/env python3
"""Turns the viewers' bar icons in clients/icons/icons.json (one source for
every client) into what each client draws them with:

- clients/apple/BarIcon.swift: SwiftUI paths from the same SVG, so Apple
  devices draw them as vectors, sharp at any scale.
- clients/icons/NAME.a8: 256 x 256 coverage masks (one byte a pixel), drawn
  by a headless Chromium; Windows and Linux average them down to the exact
  pixel size wanted, which is four or more samples a pixel.

Run after changing icons.json."""
import json, math, os, pathlib, re, subprocess, tempfile
import xml.etree.ElementTree as ET
from PIL import Image

root = pathlib.Path(__file__).resolve().parents[2]
src = json.loads((root / "clients/icons/icons.json").read_text())
chrome = os.path.expanduser("~/Library/Caches/ms-playwright/chromium_headless_shell-1259/chrome-headless-shell-mac-arm64/chrome-headless-shell")
N = 256
STROKE = src["stroke"]


def masks():
    with tempfile.TemporaryDirectory() as tmp:
        for name, body in src["icons"].items():
            svg = (f"<svg xmlns='http://www.w3.org/2000/svg' width='{N}' height='{N}' viewBox='{src['viewBox']}' "
                   f"fill='none' stroke='white' color='white' stroke-width='{STROKE}' stroke-linecap='round' stroke-linejoin='round'>{body}</svg>")
            html = pathlib.Path(tmp, "i.html")
            html.write_text(f"<html><body style='margin:0;background:transparent'>{svg}</body></html>")
            png = pathlib.Path(tmp, "i.png")
            subprocess.run([chrome, "--headless", "--hide-scrollbars", "--default-background-color=00000000",
                            f"--window-size={N},{N}", f"--screenshot={png}", "--force-device-scale-factor=1", "file://" + str(html)],
                           check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
            im = Image.open(png).convert("RGBA").crop((0, 0, N, N))
            (root / "clients/icons" / f"{name}.a8").write_bytes(im.getchannel("A").tobytes())
            old = root / "clients/icons" / f"{name}.rgba"
            if old.exists():
                old.unlink()


def arc(x1, y1, rx, ry, phi, large, sweep, x2, y2):
    """An SVG arc as cubic Béziers: [(c1, c2, end)]."""
    if rx == 0 or ry == 0:
        return [((x1, y1), (x2, y2), (x2, y2))]
    phi = math.radians(phi)
    cp, sp = math.cos(phi), math.sin(phi)
    dx, dy = (x1 - x2) / 2, (y1 - y2) / 2
    x1p, y1p = cp * dx + sp * dy, -sp * dx + cp * dy
    rx, ry = abs(rx), abs(ry)
    lam = x1p ** 2 / rx ** 2 + y1p ** 2 / ry ** 2
    if lam > 1:
        rx, ry = rx * math.sqrt(lam), ry * math.sqrt(lam)
    num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    co = math.sqrt(max(0, num / den)) * (-1 if large == sweep else 1)
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx = cp * cxp - sp * cyp + (x1 + x2) / 2
    cy = sp * cxp + cp * cyp + (y1 + y2) / 2
    ang = lambda ux, uy, vx, vy: math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
    t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    n = max(1, math.ceil(abs(dt) / (math.pi / 2)))
    out = []
    for i in range(n):
        a, b = t1 + dt * i / n, t1 + dt * (i + 1) / n
        k = 4 / 3 * math.tan((b - a) / 4)
        pt = lambda t: (cx + rx * math.cos(t) * cp - ry * math.sin(t) * sp, cy + rx * math.cos(t) * sp + ry * math.sin(t) * cp)
        d = lambda t: (-rx * math.sin(t) * cp - ry * math.cos(t) * sp, -rx * math.sin(t) * sp + ry * math.cos(t) * cp)
        p0, p3 = pt(a), pt(b)
        d0, d3 = d(a), d(b)
        out.append(((p0[0] + k * d0[0], p0[1] + k * d0[1]), (p3[0] - k * d3[0], p3[1] - k * d3[1]), p3))
    return out


def f(v):
    return f"{v:.3f}".rstrip("0").rstrip(".")


def swift_path(el):
    """One element as Swift lines on `p`."""
    a = el.attrib
    if el.tag == "rect":
        x, y, w, h = (float(a[k]) for k in ("x", "y", "width", "height"))
        r = float(a.get("rx", 0))
        return [f"p.addRoundedRect(in: CGRect(x: {f(x)}, y: {f(y)}, width: {f(w)}, height: {f(h)}), cornerSize: CGSize(width: {f(r)}, height: {f(r)}))"]
    if el.tag == "circle":
        cx, cy, r = (float(a[k]) for k in ("cx", "cy", "r"))
        return [f"p.addEllipse(in: CGRect(x: {f(cx - r)}, y: {f(cy - r)}, width: {f(2 * r)}, height: {f(2 * r)}))"]
    assert el.tag == "path", el.tag
    toks = re.findall(r"[MmLlHhVvAaCcZz]|-?\d*\.?\d+(?:e-?\d+)?", a["d"])
    out, i, cmd = [], 0, None
    x = y = sx = sy = 0.0
    def num():
        nonlocal i
        v = float(toks[i]); i += 1
        return v
    while i < len(toks):
        if re.match(r"[A-Za-z]", toks[i]):
            cmd = toks[i]; i += 1
        rel = cmd.islower()
        c = cmd.upper()
        if c == "Z":
            out.append("p.closeSubpath()"); x, y = sx, sy
            continue
        if c == "M":
            nx, ny = num(), num()
            x, y = (x + nx, y + ny) if rel else (nx, ny)
            sx, sy = x, y
            out.append(f"p.move(to: CGPoint(x: {f(x)}, y: {f(y)}))")
            cmd = "l" if rel else "L"
        elif c == "L":
            nx, ny = num(), num()
            x, y = (x + nx, y + ny) if rel else (nx, ny)
            out.append(f"p.addLine(to: CGPoint(x: {f(x)}, y: {f(y)}))")
        elif c == "H":
            n = num(); x = x + n if rel else n
            out.append(f"p.addLine(to: CGPoint(x: {f(x)}, y: {f(y)}))")
        elif c == "V":
            n = num(); y = y + n if rel else n
            out.append(f"p.addLine(to: CGPoint(x: {f(x)}, y: {f(y)}))")
        elif c == "C":
            v = [num() for _ in range(6)]
            if rel:
                v = [v[k] + (x if k % 2 == 0 else y) for k in range(6)]
            out.append(f"p.addCurve(to: CGPoint(x: {f(v[4])}, y: {f(v[5])}), control1: CGPoint(x: {f(v[0])}, y: {f(v[1])}), control2: CGPoint(x: {f(v[2])}, y: {f(v[3])}))")
            x, y = v[4], v[5]
        elif c == "A":
            rx, ry, phi, large, sweep, nx, ny = (num() for _ in range(7))
            ex, ey = (x + nx, y + ny) if rel else (nx, ny)
            for c1, c2, e in arc(x, y, rx, ry, phi, int(large), int(sweep), ex, ey):
                out.append(f"p.addCurve(to: CGPoint(x: {f(e[0])}, y: {f(e[1])}), control1: CGPoint(x: {f(c1[0])}, y: {f(c1[1])}), control2: CGPoint(x: {f(c2[0])}, y: {f(c2[1])}))")
            x, y = ex, ey
        else:
            raise ValueError(cmd)
    return out


def swift():
    lines = ["// Generated by tools/ui/icons.py from clients/icons/icons.json: the bar icons",
             "// every client shares, as vector paths. Do not edit by hand.", "import SwiftUI", "",
             "/// One shared bar icon, drawn as a vector in a 20 x 20 box scaled to fit;",
             "/// tinted by foregroundStyle like a symbol.",
             "struct BarIcon: View {", "  let name: String", "",
             "  static func image(_ name: String) -> BarIcon { BarIcon(name: name) }", "",
             "  var body: some View {",
             "    Canvas { context, size in",
             "      let k = min(size.width, size.height) / 20",
             "      let move = CGAffineTransform(translationX: (size.width - 20 * k) / 2, y: (size.height - 20 * k) / 2).scaledBy(x: k, y: k)",
             "      for (path, width) in BarIcon.parts(name) {",
             "        let p = path.applying(move)",
             "        if width > 0 {",
             "          context.stroke(p, with: .foreground, style: StrokeStyle(lineWidth: width * k, lineCap: .round, lineJoin: .round))",
             "        } else {",
             "          context.fill(p, with: .foreground)",
             "        }",
             "      }",
             "    }",
             "    .accessibilityHidden(true)",
             "  }",
             "  // Kept so callers written for the image still read the same.",
             "  func resizable() -> BarIcon { self }", "",
             "  /// The icon's parts: a path and its stroke width, 0 for a filled part.",
             "  static func parts(_ name: String) -> [(Path, CGFloat)] {",
             "    switch name {"]
    for name, body in src["icons"].items():
        tree = ET.fromstring(f"<g>{body}</g>")
        lines.append(f'    case "{name}":')
        lines.append("      return [")
        for el in tree:
            filled = el.attrib.get("fill") == "currentColor" and el.attrib.get("stroke") == "none"
            width = 0 if filled else float(el.attrib.get("stroke-width", STROKE))
            body_lines = swift_path(el)
            lines.append("        (Path { p in")
            lines += [f"          {l}" for l in body_lines]
            lines.append(f"        }}, {f(width)}),")
            # A filled shape with a stroke too (mic.fill's capsule).
            if el.attrib.get("fill") == "currentColor" and el.attrib.get("stroke") != "none":
                lines.append("        (Path { p in")
                lines += [f"          {l}" for l in body_lines]
                lines.append(f"        }}, {f(STROKE)}),")
        lines.append("      ]")
    lines += ["    default:", "      return []", "    }", "  }", "}", ""]
    bar = src["bar"]
    lines += ["/// Every viewer's bar in units of its button circle d (icons.json \"bar\"):",
              "/// the capsule is d + 2 pad thick, and its radius minus pad is the circle's.",
              "struct BarShape {",
              "  let d: CGFloat",
              f"  var pad: CGFloat {{ (d * {bar['pad']}).rounded() }}",
              f"  var gap: CGFloat {{ (d * {bar['gap']}).rounded() }}",
              f"  var icon: CGFloat {{ (d * {bar['icon']}).rounded() }}",
              f"  var mark: CGFloat {{ d * {bar['mark']} }}",
              "  var thick: CGFloat { d + 2 * pad }",
              "  func length(_ n: Int) -> CGFloat { CGFloat(n) * d + CGFloat(max(0, n - 1)) * gap + 2 * pad }",
              f"  static let phone = BarShape(d: {bar['phone']})",
              f"  static let tv = BarShape(d: {bar['tv']})",
              "  /// The bar hidden: its tab (icons.json \"bar\" \"tab\").",
              f"  static let tab = (w: CGFloat({bar['tab']['w']}), h: CGFloat({bar['tab']['h']}), hitW: CGFloat({bar['tab']['hit_w']}), hitH: CGFloat({bar['tab']['hit_h']}), alpha: {bar['tab']['alpha']}, rest: {bar['tab']['rest']}, fade: {float(bar['tab']['fade'])}, edge: {bar['tab']['edge']}, edgeW: CGFloat({bar['tab']['edge_w']}))",
              "  /// A desktop window, from its short side.",
              "  static func desktop(_ size: CGSize) -> BarShape {",
              f"    BarShape(d: min({bar['desktop_max']}, max({bar['desktop_min']}, (min(size.width, size.height) * {bar['desktop_short']}).rounded())))",
              "  }",
              "}", ""]
    lines += ring_swift() + panel_swift() + ssh_swift()
    (root / "clients/apple/BarIcon.swift").write_text("\n".join(lines))


def q(text):
    return json.dumps(text, ensure_ascii=False)


def panel_swift():
    """More's rows, in icons.json "panel" order: every Apple viewer lists them
    from here, so their order and names can't drift from the other viewers'."""
    panel = src["panel"]
    items = panel["items"]
    out = ["/// More's rows on every viewer, in order (icons.json \"panel\"). A viewer",
           "/// shows the ones whose `on` lists it, when it can do them now.",
           "enum PanelItem: String, CaseIterable {"]
    out.append("  case " + ", ".join(i["id"] for i in items))
    out.append("  var title: String {")
    out.append("    switch self {")
    out += [f"    case .{i['id']}: return T({q(i['title'])})" for i in items]
    out += ["    }", "  }", "  /// The title while it is on, for the rows that turn something on.", "  var then: String? {", "    switch self {"]
    out += [f"    case .{i['id']}: return {'T(' + q(i['then']) + ')' if 'then' in i else 'nil'}" for i in items]
    out += ["    }", "  }", "  /// Its letter on a keyboard, beside the row.", "  var key: String? {", "    switch self {"]
    out += [f"    case .{i['id']}: return {q(i['key']) if 'key' in i else 'nil'}" for i in items]
    out += ["    }", "  }", "  /// The viewers that have it.", "  var on: Set<String> {", "    switch self {"]
    out += [f"    case .{i['id']}: return [{', '.join(q(d) for d in i['on'])}]" for i in items]
    out += ["    }", "  }"]
    hs = panel["header_sample"]
    out += ["  /// The header's numbers, the same on every viewer.",
            "  static func detail(rtt: Double, fps: Double, mbps: Double) -> String {",
            "    let ms = rtt > 0 ? decimals(rtt, 0) : \"–\"",
            "    let f = fps > 0 ? decimals(fps, 0) : \"–\"",
            "    return T(\"\\(ms) ms · \\(f) fps · \\(decimals(mbps, 1)) Mb/s\")",
            "  }",
            f"  static let sample = (rtt: {hs['rtt']}, fps: {hs['fps']}, mbps: {hs['mbps']}, text: {q(hs['text'])}, unknown: {q(hs['unknown'])}) // English",
            "  /// Over the monitors that another window can show, at the end of Screen's list.",
            f"  static let also = T({q(panel['screen']['also'])})",
            "  /// The keyboard viewers' shortcuts at the foot, in order.",
            "  static let footer: [(String, String)] = [" + ", ".join(f"({q(k)}, T({q(l)}))" for k, l in panel["footer"]["keyboard"]) + "] // English",
            "}", ""]
    return out


def ring_swift():
    """The quick menu's spots (icons.json "ring")."""
    spots, default = src["ring"]["spots"], src["ring"]["default"]
    out = ["/// The quick menu's spots on every viewer (icons.json \"ring\"), besides the person's own shortcuts.",
           "enum RingSpot: String, CaseIterable {",
           "  case " + ", ".join(f"`{i['id']}`" if i["id"] == "return" else i["id"] for i in spots)]
    def by(head, value):
        return [f"  var {head} {{", "    switch self {"] + [f"    case .{i['id']}: return {value(i)}" for i in spots] + ["    }", "  }"]
    out += by("title: String", lambda i: f"T({q(i['title'])})")
    out += ["  /// Its title while it is on."] + by("then: String?", lambda i: f"T({q(i['then'])})" if "then" in i else "nil")
    out += ["  /// Its letter on a keyboard, while the menu is open."] + by("key: String?", lambda i: f"{q(i['key'])} // English" if "key" in i else "nil")
    out += ["  /// Its title on a Mac computer."] + by("mac: String?", lambda i: f"T({q(i['mac'])})" if "mac" in i else "nil")
    out += ["  /// Its icon, empty for the logo."] + by("icon: String", lambda i: q(i["icon"]))
    out += by("thenIcon: String?", lambda i: q(i["then_icon"]) if "then_icon" in i else "nil")
    out += ["  /// The viewers that have it."] + by("on: Set<String>", lambda i: "[" + ", ".join(q(d) for d in i["on"]) + "]")
    out += [f"  static let {k}: [RingSpot] = [{', '.join('.' + s for s in v)}]" for k, v in default.items() if k in ("touch", "desktop", "tv")]
    return out + [f"  static let most = (pulled: {src['ring']['most']['pulled']}, whole: {src['ring']['most']['whole']})", "}", ""]


def ssh_swift():
    """The commands that type a code over SSH (icons.json "ssh")."""
    ssh = src["ssh"]
    code = lambda c: q(c).replace("{code}", "\\(code)")
    return ["/// How to type this device's code on a computer that nobody sits at (icons.json \"ssh\").",
            "enum OverSSH {",
            f"  static let title = T({q(ssh['title'])})",
            f"  static let note = T({q(ssh['note'])})",
            "  static func commands(_ code: String) -> [(on: String, run: String)] {",
            "    [",
            *(f"      ({q(on)}, {code(run)}), // English" for on, run in ssh["commands"]),
            "    ]",
            "  }", "}", ""]


def panel_kotlin():
    """The same rows for Android, as clients/android/.../PanelItems.kt."""
    panel = src["panel"]
    items = panel["items"]
    out = ["// Generated by tools/ui/icons.py from clients/icons/icons.json \"panel\":",
           "// More's rows on every viewer, in order. Do not edit by hand.",
           "package `in`.kix.laminar", "",
           "/** More's rows in order. A viewer shows the ones whose `on` lists it, when it can do them now. */",
           "enum class PanelItem(val title: String, val then: String?, val on: Set<String>) {"]
    out += [f"    {i['id']}({q(i['title'])}, {q(i['then']) if 'then' in i else 'null'}, setOf({', '.join(q(d) for d in i['on'])}))," for i in items]
    out[-1] = out[-1][:-1] + ";"
    out += ["", "    companion object {",
            "        /** The header's numbers, the same on every viewer. */",
            "        fun detail(rtt: Int, fps: Int, mbps: Float): String =",
            '            F("{rtt} ms · {fps} fps · {mbps} Mb/s", if (rtt > 0) rtt else "–", if (fps > 0) fps else "–", "%.1f".format(mbps))',
            "    }", "}", ""]
    kt = lambda i: "null" if i is None else q(i)
    out += ["/** The quick menu's spots on every viewer (icons.json \"ring\"), besides the person's own shortcuts. */",
            "enum class RingSpot(val id: String, val title: String, val then: String?, val mac: String?, val icon: String, val thenIcon: String?, val on: Set<String>) {"]
    out += [f"    {i['id'][0].upper() + i['id'][1:]}({q(i['id'])}, {q(i['title'])}, {kt(i.get('then'))}, {kt(i.get('mac'))}, {q(i['icon'])}, {kt(i.get('then_icon'))}, setOf({', '.join(q(d) for d in i['on'])}))," for i in src["ring"]["spots"]]
    out[-1] = out[-1][:-1] + ";"
    out += ["", "    companion object {", f"        val touch = listOf({', '.join(q(i) for i in src['ring']['default']['touch'])})", f"        const val MOST = {src['ring']['most']['pulled']}", "    }", "}", ""]
    ssh = src["ssh"]
    code = lambda c: q(c).replace("{code}", "$code")
    out += ["/** How to type this device's code on a computer that nobody sits at (icons.json \"ssh\"). */",
            "object OverSSH {", f"    const val title = {q(ssh['title'])}", f"    const val note = {q(ssh['note'])}",
            "    fun commands(code: String) = listOf(" + ", ".join(f"{q(on)} to {code(run)}" for on, run in ssh["commands"]) + ")", "}", ""]
    (root / "clients/android/src/main/java/in/kix/laminar/PanelItems.kt").write_text("\n".join(out))


def web_icons():
    """The shortcut icons for the web client, as SVG bodies."""
    names = src["shortcuts"]["icons"]
    out = ["// Generated by tools/ui/icons.py from clients/icons/icons.json: the icons a",
           "// shortcut can show, as on every viewer. Do not edit by hand.",
           "export const ICONS = {"]
    out += [f"  {json.dumps(n)}: {json.dumps(src['icons']['sc.' + n])}," for n in names]
    spots = [{**i, "svg": src["icons"].get(i["icon"], ""), **({"then_svg": src["icons"][i["then_icon"]]} if "then_icon" in i else {})} for i in src["ring"]["spots"] if "web" in i["on"] or "android" in i["on"]]
    out += ["};", "// The quick menu's spots (icons.json \"ring\").", f"export const RING = {json.dumps({'spots': spots, 'default': src['ring']['default'], 'most': src['ring']['most']}, ensure_ascii=False)};", "// How to type this page's code on a computer that nobody sits at.", f"export const SSH = {json.dumps({k: v for k, v in src['ssh'].items() if k != '_'}, ensure_ascii=False)};", f"export const PLUS = {json.dumps(src['icons']['plus'])};", ""]
    (root / "clients/web/web/scicons.js").write_text("\n".join(out))


import sys
if "--swift" not in sys.argv:
    masks()
swift()
panel_kotlin()
web_icons()
