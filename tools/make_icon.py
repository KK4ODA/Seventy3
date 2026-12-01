"""Draws the Seventy3 icons: "73" on the app's dark panel colour, with a
small spectrum trace under it at the larger sizes; Seventy3 Lite's has a
blue "73" and "LITE" instead of the trace.

    python3 tools/make_icon.py

Writes apps/seventy3/assets/icon/seventy3-<size>.png and seventy3.ico, and
apps/seventy3-lite/assets/icon/seventy3-lite-<size>.png (up to 1024, for the
macOS icon) and seventy3-lite.ico.
Needs Pillow and the DejaVu Sans Bold font (Bitstream Vera licence)."""

import glob
import math
import os
import sys

from PIL import Image, ImageDraw, ImageFont

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
OUT = os.path.join(REPO, "apps", "seventy3", "assets", "icon")
OUT_LITE = os.path.join(REPO, "apps", "seventy3-lite", "assets", "icon")
BG = (0x12, 0x16, 0x1D, 255)
BORDER = (0x3A, 0x44, 0x52, 255)
ACCENT = (0xFF, 0xB3, 0x47, 255)
TRACE = (0x6F, 0xB8, 0xF0, 255)
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def font(px):
    for d in ["/usr/share/fonts", os.path.expanduser("~/.fonts"), "C:/Windows/Fonts", "/Library/Fonts"]:
        hits = glob.glob(os.path.join(d, "**", "DejaVuSans-Bold.ttf"), recursive=True)
        if hits:
            return ImageFont.truetype(hits[0], px)
    sys.exit("DejaVuSans-Bold.ttf not found")


def draw(size, lite=False):
    # Draw large and scale down for clean edges.
    s = 1024
    im = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    small = size <= 24
    pad = 0 if small else s * 0.04
    r = s * (0.18 if small else 0.22)
    d.rounded_rectangle([pad, pad, s - pad, s - pad], radius=r, fill=BG, outline=None if small else BORDER, width=int(s * 0.018))
    # "73", as large as fits.
    text = "73"
    px = int(s * (0.68 if small else 0.56))
    f = font(px)
    box = d.textbbox((0, 0), text, font=f)
    w, h = box[2] - box[0], box[3] - box[1]
    cy = s * (0.5 if small else 0.40)
    d.text((s / 2 - w / 2 - box[0], cy - h / 2 - box[1]), text, font=f, fill=TRACE if lite else ACCENT)
    if lite and not small:
        f2 = font(int(s * 0.17))
        b2 = d.textbbox((0, 0), "LITE", font=f2)
        w2, h2 = b2[2] - b2[0], b2[3] - b2[1]
        d.text((s / 2 - w2 / 2 - b2[0], s * 0.80 - h2 / 2 - b2[1]), "LITE", font=f2, fill=ACCENT)
    elif not small:
        # A spectrum trace with one signal, as on the panadapter.
        y0 = s * 0.80
        pts = []
        for i in range(161):
            x = s * 0.13 + i * (s * 0.74) / 160
            u = (i - 96) / 7.0
            noise = 0.007 * math.sin(i * 0.9) + 0.005 * math.sin(i * 2.3 + 1.0)
            peak = 0.17 * math.exp(-u * u)
            pts.append((x, y0 - s * (noise + peak)))
        d.line(pts, fill=TRACE, width=int(s * 0.03), joint="curve")
    return im.resize((size, size), Image.LANCZOS)


def main():
    os.makedirs(OUT, exist_ok=True)
    images = {n: draw(n) for n in SIZES}
    for n, im in images.items():
        im.save(os.path.join(OUT, f"seventy3-{n}.png"))
    ico_sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    images[256].save(os.path.join(OUT, "seventy3.ico"), sizes=[(n, n) for n in ico_sizes], append_images=[images[n] for n in ico_sizes if n != 256])
    print("wrote", OUT)
    os.makedirs(OUT_LITE, exist_ok=True)
    lite = {n: draw(n, lite=True) for n in SIZES + [512, 1024]}
    for n, im in lite.items():
        im.save(os.path.join(OUT_LITE, f"seventy3-lite-{n}.png"))
    lite[256].save(os.path.join(OUT_LITE, "seventy3-lite.ico"), sizes=[(n, n) for n in ico_sizes], append_images=[lite[n] for n in ico_sizes if n != 256])
    print("wrote", OUT_LITE)


if __name__ == "__main__":
    main()
