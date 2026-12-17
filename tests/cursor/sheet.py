"""Draws the cursors HostCursor made (LAMINAR_CURSOR_DUMP) as a sharp Mac
screen shows them: each on white and on black at 2 pixels a point, with the
click point as a red dot, and its numbers. python3 sheet.py DUMP OUT.png [--unit 1.0]"""
import json, pathlib, sys
from PIL import Image, ImageDraw, ImageFont

dump, out = pathlib.Path(sys.argv[1]), sys.argv[2]
unit = sys.argv[4] if len(sys.argv) > 4 else "1.0"
names = [l.split() for l in (dump / "names.txt").read_text().splitlines()]
font = ImageFont.truetype("/System/Library/Fonts/SFNS.ttf", 20)
small = ImageFont.truetype("/System/Library/Fonts/SFNS.ttf", 16)
cells = []
for i, (name, u, source) in enumerate(names):
    if u != unit:
        continue
    j = json.loads((dump / f"{i:04d}.json").read_text())
    shown = dump / f"{i:04d}-shown.tiff"
    img = None
    if shown.exists() and j["shown_w"] > 1:
        img = Image.open(shown).convert("RGBA").resize((round(j["shown_w"] * 2), round(j["shown_h"] * 2)), Image.LANCZOS)
    cells.append((name, source, j, img))
T, cols = 150, 5
W, H = cols * (2 * T + 30), ((len(cells) + cols - 1) // cols) * (T + 70)
sheet = Image.new("RGB", (W, H), (236, 236, 236))
d = ImageDraw.Draw(sheet)
for k, (name, source, j, img) in enumerate(cells):
    x, y = (k % cols) * (2 * T + 30) + 10, (k // cols) * (T + 70) + 10
    for n, bg in enumerate([(255, 255, 255), (0, 0, 0)]):
        tile = Image.new("RGB", (T, T), bg)
        ox, oy = 40, 40
        if img:
            tile.paste(img, (ox, oy), img)
            hx, hy = ox + j["shown_hot_x"] * 2, oy + j["shown_hot_y"] * 2
            ImageDraw.Draw(tile).ellipse((hx - 3, hy - 3, hx + 3, hy + 3), fill=(255, 40, 40))
        sheet.paste(tile, (x + n * (T + 6), y))
    d.text((x, y + T + 4), f"{name}  ({source})", fill=(0, 0, 0), font=font)
    if img:
        d.text((x, y + T + 30), f"{j['w']}x{j['h']} px, click {j['hot_x']},{j['hot_y']} -> {j['shown_w']:.0f}x{j['shown_h']:.0f} pt, click {j['shown_hot_x']:.1f},{j['shown_hot_y']:.1f}", fill=(70, 70, 70), font=small)
    else:
        d.text((x, y + T + 30), "no cursor shown", fill=(70, 70, 70), font=small)
sheet.save(out)
print(out, len(cells))
