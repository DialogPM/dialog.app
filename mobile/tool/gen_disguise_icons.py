#!/usr/bin/env python3
"""Draws the launcher icons the user can choose instead of the standard one (settings >
Privacy > App icon):
- the disguised ones: original, plain artwork of a weather app, a notes app, a calculator, a
  clock, a calendar and a compass, so the app does not stand out on the home screen;
- the colour variants: the mark of the standard icon (app/public/icon.svg) in other colours.
Run from the mobile/ directory (needs Pillow):

    python3 tool/gen_disguise_icons.py

Writes, for each icon:
- Android: mipmap-*/ic_launcher_<name>.png (legacy icon, Android 7), mipmap-*/ic_launcher_<name>_foreground.png
  and mipmap-anydpi-v26/ic_launcher_<name>.xml (adaptive icon), values/disguise_colors.xml and
  values/icon_colors.xml (the backgrounds of the disguised icons and of the colour variants);
- iOS: Assets.xcassets/AppIcon<Name>.appiconset (one 1024 px image; Xcode makes the sizes);
- the app: assets/app_icons/<name>.png, the previews in the settings (the one of the standard
  icon is made from AppIcon.appiconset).
"""
import math
import os

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
MOBILE = os.path.dirname(HERE)
RES = os.path.join(MOBILE, "android", "app", "src", "main", "res")
XCASSETS = os.path.join(MOBILE, "ios", "Runner", "Assets.xcassets")
PREVIEWS = os.path.join(MOBILE, "assets", "app_icons")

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


def clock_fg(d, scale, ox, oy):
    """A round face with four marks, showing twenty past eight."""
    cx, cy = ox + 0.5 * scale, oy + 0.5 * scale

    def disc(x, y, r, fill):
        d.ellipse([x - r * scale, y - r * scale, x + r * scale, y + r * scale], fill=fill)

    def hand(angle, start, end, width, fill):
        a = math.radians(angle - 90)
        x1, y1 = cx + math.cos(a) * start * scale, cy + math.sin(a) * start * scale
        x2, y2 = cx + math.cos(a) * end * scale, cy + math.sin(a) * end * scale
        d.line([(x1, y1), (x2, y2)], fill=fill, width=int(width * scale))
        disc(x1, y1, width / 2, fill)
        disc(x2, y2, width / 2, fill)

    disc(cx, cy, 0.38, (92, 66, 102))
    disc(cx, cy, 0.32, (250, 243, 232))
    for angle in range(0, 360, 90):
        hand(angle, 0.25, 0.27, 0.035, (190, 174, 186))
    hand(250, 0, 0.14, 0.05, (92, 66, 102))
    hand(120, 0, 0.21, 0.04, (92, 66, 102))
    disc(cx, cy, 0.04, (226, 150, 84))


def calendar_fg(d, scale, ox, oy):
    """A page with two rings and a month of plain squares, one of them marked."""
    def p(x, y):
        return ox + x * scale, oy + y * scale
    x0, y0 = p(0.15, 0.2)
    x1, y1 = p(0.85, 0.85)
    head = y0 + 0.17 * scale
    d.rounded_rectangle([x0, y0, x1, y1], radius=0.08 * scale, fill=(247, 249, 240))
    d.rounded_rectangle([x0, y0, x1, head], radius=0.08 * scale, fill=(48, 84, 62))
    d.rectangle([x0, y0 + 0.08 * scale, x1, head], fill=(48, 84, 62))
    for x in (0.33, 0.67):
        rx, ry = p(x, 0.13)
        d.rounded_rectangle([rx - 0.03 * scale, ry, rx + 0.03 * scale, ry + 0.15 * scale], radius=0.03 * scale, fill=(222, 230, 212))
    # 4 x 3 days.
    kw = 0.1 * scale
    gap = (x1 - x0 - 0.16 * scale - 4 * kw) / 3
    for row in range(3):
        for col in range(4):
            kx = x0 + 0.08 * scale + col * (kw + gap)
            ky = head + 0.07 * scale + row * (kw + 0.035 * scale)
            fill = (232, 160, 72) if (row, col) == (1, 2) else (190, 206, 184)
            d.rounded_rectangle([kx, ky, kx + kw, ky + kw], radius=0.025 * scale, fill=fill)


def compass_fg(d, scale, ox, oy):
    """A brass pocket compass: a ring at the top, a dark dial and a slim needle."""
    cx, cy = ox + 0.5 * scale, oy + 0.55 * scale

    def disc(x, y, r, fill):
        d.ellipse([x - r * scale, y - r * scale, x + r * scale, y + r * scale], fill=fill)

    def at(angle, r):
        a = math.radians(angle - 90)
        return cx + math.cos(a) * r * scale, cy + math.sin(a) * r * scale

    ry = cy - 0.4 * scale
    d.ellipse([cx - 0.09 * scale, ry - 0.09 * scale, cx + 0.09 * scale, ry + 0.09 * scale], outline=(110, 78, 46), width=int(0.035 * scale))
    disc(cx, cy, 0.36, (110, 78, 46))
    disc(cx, cy, 0.3, (54, 62, 58))
    for angle in range(0, 360, 90):
        x, y = at(angle, 0.25)
        disc(x, y, 0.016, (214, 200, 168))
    # The needle: two halves of a slim diamond.
    tilt = 30
    left, right = at(tilt - 90, 0.055), at(tilt + 90, 0.055)
    d.polygon([at(tilt, 0.21), left, right], fill=(236, 164, 70))
    d.polygon([at(tilt + 180, 0.21), left, right], fill=(240, 232, 212))
    disc(cx, cy, 0.022, (54, 62, 58))


def arc_points(cx, cy, r, start, end, steps=720):
    """Points of a circle arc, clockwise on screen from `start` to `end` (degrees)."""
    return [
        (cx + r * math.cos(math.radians(start + (end - start) * i / steps)), cy + r * math.sin(math.radians(start + (end - start) * i / steps)))
        for i in range(steps + 1)
    ]


def arc_between(x1, y1, x2, y2, r, large):
    """Points of the clockwise SVG arc "A r r 0 <large> 1 x2 y2" from (x1, y1)."""
    mx, my, dx, dy = (x1 + x2) / 2, (y1 + y2) / 2, x2 - x1, y2 - y1
    q = math.hypot(dx, dy)
    r = max(r, q / 2)  # as SVG does when the radius cannot reach both ends
    h = math.sqrt(r * r - q * q / 4) * (1 if large else -1)
    # The centre is on the right of the way from start to end for a small clockwise arc.
    cx, cy = mx + h * dy / q, my - h * dx / q
    a1 = math.degrees(math.atan2(y1 - cy, x1 - cx))
    a2 = math.degrees(math.atan2(y2 - cy, x2 - cx))
    return arc_points(cx, cy, r, a1, a2 if a2 > a1 else a2 + 360)


def mark(size, ink):
    """The mark of the standard icon as in app/public/icon.svg (path "M21 12a8 8 0 0 1-11.6
    7.1L4 20l1-4.6A8 8 0 1 1 21 12z", 1.9 wide), in `ink` on a transparent `size` px square."""
    path = arc_between(21, 12, 9.4, 19.1, 8, False) + [(4, 20)] + arc_between(5, 15.4, 21, 12, 8, True)
    k = 4  # drawn larger, then scaled down for smooth edges
    f = size * k / 1024
    pts = [((230.5 + x * 23.458) * f, (230.5 + y * 23.458) * f) for x, y in path]
    r = 1.9 * 23.458 * f / 2
    mask = Image.new("L", (size * k, size * k), 0)
    d = ImageDraw.Draw(mask)
    for (x1, y1), (x2, y2) in zip(pts, pts[1:] + pts[:1]):
        n = max(1, int(math.hypot(x2 - x1, y2 - y1) / 4))
        for i in range(n):
            x, y = x1 + (x2 - x1) * i / n, y1 + (y2 - y1) * i / n
            d.ellipse([x - r, y - r, x + r, y + r], fill=255)
    img = Image.new("RGBA", (size, size), ink + (0,))
    img.putalpha(mask.resize((size, size), Image.LANCZOS))
    return img


# The disguised icons (kDisguiseIcons, lib/state/prefs.dart).
ICONS = {
    # name: (gradient top, gradient bottom, adaptive background, foreground drawer)
    "weather": ((88, 170, 235), (39, 110, 196), "#3F8CD9", weather_fg),
    "notes": ((252, 231, 160), (245, 205, 110), "#F7D982", notes_fg),
    "calc": ((84, 110, 122), (52, 72, 82), "#465E6A", calc_fg),
    "clock": ((186, 150, 190), (150, 112, 158), "#A883AE", clock_fg),
    "calendar": ((136, 184, 132), (92, 146, 98), "#72A573", calendar_fg),
    "compass": ((228, 204, 158), (204, 172, 118), "#D8BC8A", compass_fg),
}

# The colour variants (kColorIcons, lib/state/prefs.dart). The standard icon is (8, 23, 15) on
# #3DBE92.
VARIANTS = {
    # name: (background, mark)
    "black": ("#0B0D0C", (255, 255, 255)),
    "white": ("#FFFFFF", (8, 23, 15)),
    "coral": ("#FF8A6B", (8, 23, 15)),
    "violet": ("#A691F5", (8, 23, 15)),
}

LEGACY = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
ADAPTIVE = {"mdpi": 108, "hdpi": 162, "xhdpi": 216, "xxhdpi": 324, "xxxhdpi": 432}


def full_icon(name):
    if name in VARIANTS:
        bg, ink = VARIANTS[name]
        img = Image.new("RGB", (S, S), bg)
        m = mark(S, ink)
        img.paste(m, (0, 0), m)
        return img
    top, bottom, _, fg = ICONS[name]
    img = gradient(top, bottom)
    fg(ImageDraw.Draw(img), S * 0.86, S * 0.07, S * 0.07)
    return img


def foreground(name):
    """Adaptive foreground: the drawing inside the 66/108 safe zone, transparent around it.
    A colour variant keeps the size of the standard icon (72/108, scripts/brand/mobile.mjs)."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    if name in VARIANTS:
        size = round(S * 72 / 108)
        img.paste(mark(size, VARIANTS[name][1]), ((S - size) // 2, (S - size) // 2))
        return img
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


def write_colors(file, prefix, backgrounds):
    lines = ['<?xml version="1.0" encoding="utf-8"?>', "<!-- Generated by tool/gen_disguise_icons.py. -->", "<resources>"]
    lines += [f'  <color name="{prefix}_{name}_background">{bg}</color>' for name, bg in backgrounds.items()]
    lines.append("</resources>")
    with open(os.path.join(RES, "values", file), "w") as f:
        f.write("\n".join(lines) + "\n")


def write_preview(name, full):
    rounded(full, 120, 0.225).save(os.path.join(PREVIEWS, f"{name}.png"), optimize=True)


def main():
    os.makedirs(PREVIEWS, exist_ok=True)
    write_preview("default", Image.open(os.path.join(XCASSETS, "AppIcon.appiconset", "Icon-App-1024x1024@1x.png")).convert("RGB"))
    write_colors("disguise_colors.xml", "disguise", {name: icon[2] for name, icon in ICONS.items()})
    write_colors("icon_colors.xml", "icon", {name: v[0] for name, v in VARIANTS.items()})
    for name in [*VARIANTS, *ICONS]:
        prefix, radius = ("icon", 0.225) if name in VARIANTS else ("disguise", 0.18)
        full = full_icon(name)
        fg = foreground(name)
        write_preview(name, full)
        for dens, px in LEGACY.items():
            rounded(full, px, radius).save(os.path.join(RES, f"mipmap-{dens}", f"ic_launcher_{name}.png"), optimize=True)
        for dens, px in ADAPTIVE.items():
            fg.resize((px, px), Image.LANCZOS).save(os.path.join(RES, f"mipmap-{dens}", f"ic_launcher_{name}_foreground.png"), optimize=True)
        with open(os.path.join(RES, "mipmap-anydpi-v26", f"ic_launcher_{name}.xml"), "w") as f:
            f.write(
                '<?xml version="1.0" encoding="utf-8"?>\n'
                "<!-- Generated by tool/gen_disguise_icons.py. -->\n"
                '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
                f'  <background android:drawable="@color/{prefix}_{name}_background"/>\n'
                f'  <foreground android:drawable="@mipmap/ic_launcher_{name}_foreground"/>\n'
                "</adaptive-icon>\n"
            )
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
    print("ok")


if __name__ == "__main__":
    main()
