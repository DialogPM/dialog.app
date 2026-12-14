#!/usr/bin/env python3
"""Draws the disguised launcher icons (settings > Privacy > App icon): original, plain artwork
of a weather app, a notes app and a calculator, so the app does not stand out on the home
screen. Run from the mobile/ directory (needs Pillow):

    python3 tool/gen_disguise_icons.py

Writes, for each icon:
- Android: mipmap-*/ic_launcher_<name>.png (legacy icon, Android 7), mipmap-*/ic_launcher_<name>_foreground.png
  and mipmap-anydpi-v26/ic_launcher_<name>.xml (adaptive icon), values/disguise_colors.xml;
- iOS: Assets.xcassets/AppIcon<Name>.appiconset (one 1024 px image; Xcode makes the sizes).
"""
import math
import os

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
MOBILE = os.path.dirname(HERE)
RES = os.path.join(MOBILE, "android", "app", "src", "main", "res")
XCASSETS = os.path.join(MOBILE, "ios", "Runner", "Assets.xcassets")

S = 1024  # drawing size


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))


def gradient(top, bottom):
    img = Image.new("RGB", (S, S), top)
    d = ImageDraw.Draw(img)
    for y in range(S):
        d.line([(0, y), (S, y)], fill=lerp(top, bottom, y / (S - 1)))
    return img


def cloud(d, cx, cy, w, fill):
    """A cloud of three circles on a rounded base, centred at (cx, cy), `w` wide."""
    h = w * 0.42
    base_top = cy - h * 0.1
    d.rounded_rectangle([cx - w / 2, base_top, cx + w / 2, cy + h / 2], radius=h * 0.5, fill=fill)
    for ox, oy, r in [(-0.22, -0.05, 0.2), (0.05, -0.2, 0.27), (0.27, -0.02, 0.17)]:
        x, y, rr = cx + ox * w, cy + oy * w, r * w
        d.ellipse([x - rr, y - rr, x + rr, y + rr], fill=fill)


def weather_fg(d, scale, ox, oy):
    """Sun behind a cloud, drawn in a box of `scale` px whose top-left is (ox, oy)."""
    def p(x, y):
        return ox + x * scale, oy + y * scale
    sx, sy = p(0.38, 0.38)
    r = 0.2 * scale
    for i in range(8):
        a = i * math.pi / 4
        x1, y1 = sx + math.cos(a) * r * 1.3, sy + math.sin(a) * r * 1.3
        x2, y2 = sx + math.cos(a) * r * 1.7, sy + math.sin(a) * r * 1.7
        d.line([(x1, y1), (x2, y2)], fill=(255, 214, 92), width=int(0.045 * scale))
    d.ellipse([sx - r, sy - r, sx + r, sy + r], fill=(255, 204, 64))
    cx, cy = p(0.58, 0.64)
    cloud(d, cx, cy, 0.62 * scale, (255, 255, 255))


def notes_fg(d, scale, ox, oy):
    def p(x, y):
        return ox + x * scale, oy + y * scale
    x0, y0 = p(0.2, 0.14)
    x1, y1 = p(0.8, 0.86)
    d.rounded_rectangle([x0, y0, x1, y1], radius=0.07 * scale, fill=(255, 253, 245))
    # A band at the top of the page, then ruled lines.
    d.rounded_rectangle([x0, y0, x1, y0 + 0.13 * scale], radius=0.07 * scale, fill=(242, 178, 51))
    d.rectangle([x0, y0 + 0.07 * scale, x1, y0 + 0.13 * scale], fill=(242, 178, 51))
    for i in range(5):
        y = y0 + (0.25 + i * 0.1) * scale
        right = x1 - 0.08 * scale - (0.14 * scale if i == 4 else 0)
        d.rounded_rectangle([x0 + 0.08 * scale, y, right, y + 0.03 * scale], radius=0.015 * scale, fill=(200, 196, 186))


def calc_fg(d, scale, ox, oy):
    def p(x, y):
        return ox + x * scale, oy + y * scale
    x0, y0 = p(0.2, 0.14)
    x1, y1 = p(0.8, 0.86)
    d.rounded_rectangle([x0, y0, x1, y1], radius=0.08 * scale, fill=(236, 240, 243))
    # Display.
    d.rounded_rectangle([x0 + 0.06 * scale, y0 + 0.06 * scale, x1 - 0.06 * scale, y0 + 0.2 * scale], radius=0.03 * scale, fill=(70, 96, 112))
    # 3 x 3 keys.
    kw = (x1 - x0 - 0.12 * scale - 0.08 * scale) / 3
    for row in range(3):
        for col in range(3):
            kx = x0 + 0.06 * scale + col * (kw + 0.04 * scale)
            ky = y0 + 0.27 * scale + row * (kw * 0.78 + 0.04 * scale)
            fill = (92, 168, 160) if (row, col) == (2, 2) else (190, 200, 207)
            d.rounded_rectangle([kx, ky, kx + kw, ky + kw * 0.78], radius=0.025 * scale, fill=fill)


ICONS = {
    # name: (gradient top, gradient bottom, adaptive background, foreground drawer)
    "weather": ((88, 170, 235), (39, 110, 196), "#3F8CD9", weather_fg),
    "notes": ((252, 231, 160), (245, 205, 110), "#F7D982", notes_fg),
    "calc": ((84, 110, 122), (52, 72, 82), "#465E6A", calc_fg),
}

LEGACY = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
ADAPTIVE = {"mdpi": 108, "hdpi": 162, "xhdpi": 216, "xxhdpi": 324, "xxxhdpi": 432}


def full_icon(name):
    top, bottom, _, fg = ICONS[name]
    img = gradient(top, bottom)
    fg(ImageDraw.Draw(img), S * 0.86, S * 0.07, S * 0.07)
    return img


def foreground(name):
    """Adaptive foreground: the drawing inside the 66/108 safe zone, transparent around it."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    scale = S * 66 / 108
    off = (S - scale) / 2
    ICONS[name][3](ImageDraw.Draw(img), scale, off, off)
    return img


def rounded(img, size, radius_frac):
    """Legacy Android icon: rounded square on transparency."""
    small = img.resize((size, size), Image.LANCZOS).convert("RGBA")
    mask = Image.new("L", (size * 4, size * 4), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, size * 4 - 1, size * 4 - 1], radius=size * 4 * radius_frac, fill=255)
    small.putalpha(mask.resize((size, size), Image.LANCZOS))
    return small


def main():
    colors = ['<?xml version="1.0" encoding="utf-8"?>', "<!-- Generated by tool/gen_disguise_icons.py. -->", "<resources>"]
    for name, (_, _, bg, _) in ICONS.items():
        full = full_icon(name)
        fg = foreground(name)
        for dens, px in LEGACY.items():
            rounded(full, px, 0.18).save(os.path.join(RES, f"mipmap-{dens}", f"ic_launcher_{name}.png"), optimize=True)
        for dens, px in ADAPTIVE.items():
            fg.resize((px, px), Image.LANCZOS).save(os.path.join(RES, f"mipmap-{dens}", f"ic_launcher_{name}_foreground.png"), optimize=True)
        with open(os.path.join(RES, "mipmap-anydpi-v26", f"ic_launcher_{name}.xml"), "w") as f:
            f.write(
                '<?xml version="1.0" encoding="utf-8"?>\n'
                "<!-- Generated by tool/gen_disguise_icons.py. -->\n"
                '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
                f'  <background android:drawable="@color/disguise_{name}_background"/>\n'
                f'  <foreground android:drawable="@mipmap/ic_launcher_{name}_foreground"/>\n'
                "</adaptive-icon>\n"
            )
        colors.append(f'  <color name="disguise_{name}_background">{bg}</color>')
        # iOS: one opaque 1024 px image, the system rounds the corners.
        set_name = f"AppIcon{name.capitalize()}"
        d = os.path.join(XCASSETS, f"{set_name}.appiconset")
        os.makedirs(d, exist_ok=True)
        full.save(os.path.join(d, "icon-1024.png"), optimize=True)
        with open(os.path.join(d, "Contents.json"), "w") as f:
            f.write(
                '{\n  "images" : [\n    {\n      "filename" : "icon-1024.png",\n      "idiom" : "universal",\n'
                '      "platform" : "ios",\n      "size" : "1024x1024"\n    }\n  ],\n'
                '  "info" : {\n    "author" : "xcode",\n    "version" : 1\n  }\n}\n'
            )
    colors.append("</resources>")
    with open(os.path.join(RES, "values", "disguise_colors.xml"), "w") as f:
        f.write("\n".join(colors) + "\n")
    print("ok")


if __name__ == "__main__":
    main()
