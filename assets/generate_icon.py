#!/usr/bin/env python3
"""Generates the RustPaper app icon (original work, MIT).

Requires Pillow:  python3 -m pip install pillow
Run from the repository root:  python3 assets/generate_icon.py
"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

ASSETS = Path(__file__).resolve().parent
S = 1024  # supersampled working size (4x the 256 master)


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))


def rounded_mask(size, radius):
    mask = Image.new("L", (size, size), 0)
    d = ImageDraw.Draw(mask)
    d.rounded_rectangle((0, 0, size - 1, size - 1), radius=radius, fill=255)
    return mask


def build():
    # Background: vertical charcoal gradient with a warm glow top-left.
    bg = Image.new("RGB", (S, S), (12, 13, 16))
    px = bg.load()
    top, bottom = (26, 27, 32), (9, 10, 13)
    for y in range(S):
        t = y / (S - 1)
        base = lerp(top, bottom, t)
        for x in range(S):
            # warm ember glow top-left
            dx = (x - S * 0.22) / (S * 0.55)
            dy = (y - S * 0.12) / (S * 0.55)
            glow = max(0.0, 1.0 - (dx * dx + dy * dy)) ** 2
            teal_dx = (x - S * 0.88) / (S * 0.5)
            teal_dy = (y - S * 0.94) / (S * 0.5)
            teal = max(0.0, 1.0 - (teal_dx * teal_dx + teal_dy * teal_dy)) ** 2.5
            r = base[0] + int(52 * glow * 0.55 + 8 * teal)
            g = base[1] + int(20 * glow * 0.55 + 46 * teal * 0.55)
            b = base[2] + int(8 * glow * 0.55 + 44 * teal * 0.55)
            px[x, y] = (min(255, r), min(255, g), min(255, b))

    # Inner hairline border.
    border = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    bd = ImageDraw.Draw(border)
    bd.rounded_rectangle((10, 10, S - 11, S - 11), radius=228, outline=(255, 255, 255, 34), width=6)

    # Mint "live wave" ribbon behind the folded mark.
    wave = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    wd = ImageDraw.Draw(wave)
    wd.ellipse((150, 330, 880, 900), outline=(69, 214, 194, 0), width=0)
    # Soft ring arc (two overlapping ellipses, masked later by glow).
    ring_layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    rd = ImageDraw.Draw(ring_layer)
    rd.ellipse((140, 360, 900, 910), outline=(69, 214, 194, 150), width=46)
    ring_layer = ring_layer.filter(ImageFilter.GaussianBlur(2))
    # Cut the ring so it reads as a rising wave under the paper plane.
    cut = Image.new("L", (S, S), 0)
    cd = ImageDraw.Draw(cut)
    cd.rectangle((0, 0, S, 560), fill=0)
    cd.rectangle((0, 560, S, S), fill=255)
    ring_layer.putalpha(Image.composite(ring_layer.getchannel("A"), Image.new("L", (S, S), 0), cut))
    glow = ring_layer.filter(ImageFilter.GaussianBlur(30))
    bg_rgba = bg.convert("RGBA")
    bg_rgba = Image.alpha_composite(bg_rgba, glow)
    bg_rgba = Image.alpha_composite(bg_rgba, ring_layer)
    bg_rgba = Image.alpha_composite(bg_rgba, wave)

    # Folded-paper play mark: a paper plane pointing right, built from facets.
    A = (176, 516)   # nose (left)
    B = (812, 286)   # top right tip
    C = (812, 746)   # bottom right tip
    M = (624, 516)   # inner fold
    K = (724, 500)   # crease apex
    facets = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    fd = ImageDraw.Draw(facets)
    # drop shadow
    shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sd.polygon([A, B, C], fill=(0, 0, 0, 140))
    shadow = shadow.filter(ImageFilter.GaussianBlur(24))
    bg_rgba = Image.alpha_composite(bg_rgba, shadow)

    # Main facets
    fd.polygon([A, B, K], fill=(255, 176, 128, 255))      # top light facet
    fd.polygon([A, K, M], fill=(255, 107, 61, 255))       # upper-mid facet
    fd.polygon([A, M, C], fill=(226, 78, 38, 255))        # bottom facet
    fd.polygon([M, K, C], fill=(176, 50, 24, 255))        # inner fold shadow
    fd.polygon([B, K, C], fill=(255, 122, 76, 255))       # rear paper body
    # Re-draw K-C fold edge subtle highlight
    fd.line([M, C], fill=(255, 150, 104, 70), width=5)
    fd.line([A, B], fill=(255, 214, 188, 110), width=5)
    bg_rgba = Image.alpha_composite(bg_rgba, facets)
    bg_rgba = Image.alpha_composite(bg_rgba, border)

    # Rounded corners.
    mask = rounded_mask(S, 228)
    out = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    out.paste(bg_rgba, (0, 0), mask)

    # Small spark dot top-left (ember-white) for a crafted feel.
    d = ImageDraw.Draw(out)
    d.ellipse((196, 170, 236, 210), fill=(255, 214, 188, 235))

    master = out.resize((512, 512), Image.LANCZOS)
    master.save(ASSETS / "icon.png")
    master.resize((256, 256), Image.LANCZOS).save(ASSETS / "icon-256.png")
    master.save(ASSETS / "icon.ico", sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    print("wrote icon.png, icon-256.png, icon.ico")


if __name__ == "__main__":
    build()
