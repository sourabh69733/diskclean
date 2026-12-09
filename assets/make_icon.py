"""Draws assets/icon.png (1024 px): a disk-usage ring on the app's dark tile.

Run: python3 assets/make_icon.py   (needs Pillow). install.sh turns the PNG into
the app's .icns with sips and iconutil.
"""
import math
import os
from PIL import Image, ImageDraw, ImageFilter

S = 1024
SS = 4  # draw large, then shrink for smooth edges
W = S * SS


def rgb(r, g, b, a=255):
    return (r, g, b, a)


BG_TOP, BG_BOTTOM = rgb(36, 42, 56), rgb(14, 16, 22)
ACCENT, PURPLE, YELLOW, TRACK = rgb(90, 200, 230), rgb(190, 120, 235), rgb(235, 190, 70), rgb(48, 54, 68)

img = Image.new("RGBA", (W, W), (0, 0, 0, 0))

# macOS icon grid: an 824 px rounded tile centred on a 1024 canvas, with a soft shadow.
m, r = 100 * SS, 185 * SS
shadow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
ImageDraw.Draw(shadow).rounded_rectangle((m, m + 12 * SS, W - m, W - m + 12 * SS), r, fill=(0, 0, 0, 110))
img.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(18 * SS)))

grad = Image.new("RGBA", (W, W))
gd = ImageDraw.Draw(grad)
for y in range(W):
    t = y / (W - 1)
    gd.line((0, y, W, y), fill=tuple(int(BG_TOP[i] + (BG_BOTTOM[i] - BG_TOP[i]) * t) for i in range(3)) + (255,))
mask = Image.new("L", (W, W), 0)
ImageDraw.Draw(mask).rounded_rectangle((m, m, W - m, W - m), r, fill=255)
img.paste(grad, (0, 0), mask)

# The ring: used space in three colours, free space as a dark track.
d = ImageDraw.Draw(img)
c, R, width = W // 2, 270 * SS, 92 * SS
box = (c - R, c - R, c + R, c + R)
d.arc(box, 0, 360, fill=TRACK, width=width)
start = -90
for frac, col in [(0.42, ACCENT), (0.18, PURPLE), (0.12, YELLOW)]:
    end = start + 360 * frac
    d.arc(box, start + 2.5, end - 2.5, fill=col, width=width)
    start = end

# Rounded ends on the first segment so it reads as a gauge.
for ang, col in [(-90 + 2.5, ACCENT)]:
    a = math.radians(ang)
    x, y = c + (R - width / 2) * math.cos(a), c + (R - width / 2) * math.sin(a)
    d.ellipse((x - width / 2, y - width / 2, x + width / 2, y + width / 2), fill=col)

# Centre: a small spindle, like a platter.
d.ellipse((c - 56 * SS, c - 56 * SS, c + 56 * SS, c + 56 * SS), fill=rgb(225, 228, 235))
d.ellipse((c - 20 * SS, c - 20 * SS, c + 20 * SS, c + 20 * SS), fill=BG_BOTTOM)

out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "icon.png")
img.resize((S, S), Image.LANCZOS).save(out)
print("wrote", out)
