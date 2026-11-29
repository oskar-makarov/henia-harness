"""Fixture shots for the visual diff tests: the same card drawn with anti-aliasing,
once as is, once with its soft edges smoothed differently, once with a button moved and a badge
added."""
import sys
from PIL import Image, ImageDraw, ImageFont

OUT = sys.argv[1]
S = 4  # supersampling
W, H = 320, 200
font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 22 * S)
small = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 13 * S)


def card(dx=0.0, button_y=130, badge=False, resample=Image.LANCZOS, text=True):
    img = Image.new("RGB", (W * S, H * S), (246, 247, 249))
    d = ImageDraw.Draw(img)
    o = int(dx * S)
    d.rounded_rectangle((20 * S + o, 20 * S, 300 * S + o, 180 * S), radius=12 * S, fill=(255, 255, 255), outline=(220, 223, 228), width=S)
    d.ellipse((36 * S + o, 36 * S, 76 * S + o, 76 * S), fill=(91, 108, 255))
    if text:
        d.text((90 * S + o, 40 * S), "Henia", font=font, fill=(20, 22, 28))
        d.text((90 * S + o, 70 * S), "Quality checks", font=small, fill=(110, 115, 125))
    d.rounded_rectangle((36 * S + o, button_y * S, 140 * S + o, (button_y + 32) * S), radius=8 * S, fill=(91, 108, 255))
    if text:
        d.text((60 * S + o, (button_y + 8) * S), "Save", font=small, fill=(255, 255, 255))
    if badge:
        d.rounded_rectangle((230 * S, 36 * S, 284 * S, 56 * S), radius=10 * S, fill=(230, 60, 80))
        d.text((242 * S, 39 * S), "New", font=small, fill=(255, 255, 255))
    return img.resize((W, H), resample)


card().save(f"{OUT}/card.png")
base = card()
aa = base.copy()
px, out = base.load(), aa.load()
shapes = card(text=False).load()
lum = lambda c: c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11
# Soft edge pixels of the shapes come out a little lighter or darker, the way another
# renderer smooths them; plain areas and the text stay the same.
for y in range(1, H - 1):
    for x in range(1, W - 1):
        if shapes[x, y] != px[x, y]:
            continue  # text: thin strokes, not soft edges of plain areas
        here = px[x, y]
        around = [px[x + i, y + j] for i in (-1, 0, 1) for j in (-1, 0, 1) if (i, j) != (0, 0)]
        lo, hi = min(around, key=lum), max(around, key=lum)
        if lum(lo) + 40 < lum(here) < lum(hi) - 40:
            t = 0.4 if (x + y) % 2 else -0.4
            target = hi if t > 0 else lo
            out[x, y] = tuple(int(a + (b - a) * abs(t)) for a, b in zip(here, target))
aa.save(f"{OUT}/card-aa.png")
card(button_y=138, badge=True).save(f"{OUT}/card-changed.png")
