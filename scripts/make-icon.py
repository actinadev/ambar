#!/usr/bin/env python3
"""Draws crates/ambar/assets/ambar.ico from the logo in crates/ambar/gui/favicon.svg.

Needs Pillow (pip install pillow). Run it again after changing the logo, and commit the result:
    python scripts/make-icon.py
"""
import io
import re
import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
SVG = ROOT / "crates/ambar/gui/favicon.svg"
OUT = ROOT / "crates/ambar/assets/ambar.ico"
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SCALE = 8  # drawn this much larger, then reduced


def polylines(d):
    """The straight-line subset of SVG paths (M L H V m l h v) that the logo uses."""
    out, pos, cmd = [], (0.0, 0.0), None
    tokens = re.findall(r"[A-Za-z]|-?\d*\.?\d+", d)
    i = 0

    def num():
        nonlocal i
        i += 1
        return float(tokens[i - 1])

    while i < len(tokens):
        if tokens[i].isalpha():
            cmd = tokens[i]
            i += 1
        rel = cmd.islower()
        c = cmd.upper()
        if c in "ML":
            x, y = num(), num()
            pos = (pos[0] + x, pos[1] + y) if rel else (x, y)
        elif c == "H":
            x = num()
            pos = (pos[0] + x if rel else x, pos[1])
        elif c == "V":
            y = num()
            pos = (pos[0], pos[1] + y if rel else y)
        else:
            sys.exit(f"unsupported path command {cmd}")
        if c == "M":
            out.append([pos])
            cmd = "l" if rel else "L"
        else:
            out[-1].append(pos)
    return out


def draw(size, svg):
    big = size * SCALE
    k = big / 24
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    back = re.search(r'<rect[^>]*rx="([\d.]+)"[^>]*fill="(#\w+)"', svg)
    d.rounded_rectangle((0, 0, big - 1, big - 1), radius=float(back[1]) * k, fill=back[2])
    colour = re.search(r'stroke="(#\w+)"', svg)[1]
    width = float(re.search(r'stroke-width="([\d.]+)"', svg)[1])
    # The mark keeps a margin, except in the smallest sizes, where every pixel counts.
    shrink = 0.92 if size <= 24 else 0.82
    paths = re.findall(r'<path d="([^"]+)"', svg)
    if size <= 24:
        paths = paths[:3]  # without the cross on the door
        width = 2.1
    w = width * k * shrink

    def at(p):
        return (12 + (p[0] - 12) * shrink) * k, (12 + (p[1] - 12) * shrink) * k

    for path in paths:
        for line in polylines(path):
            pts = [at(p) for p in line]
            d.line(pts, fill=colour, width=round(w), joint="curve")
            for x, y in pts:
                d.ellipse((x - w / 2, y - w / 2, x + w / 2, y + w / 2), fill=colour)
    return img.resize((size, size), Image.LANCZOS)


def bmp(img):
    """A 32-bit DIB with an empty mask, as icons store it; readable by every Windows API."""
    n = img.width
    b, g, r, a = (img.getchannel(c) for c in "BGRA")
    pixels = Image.merge("RGBA", (b, g, r, a)).transpose(Image.FLIP_TOP_BOTTOM).tobytes()
    mask = b"\0" * (((n + 31) // 32) * 4 * n)
    return struct.pack("<IiiHHIIiiII", 40, n, n * 2, 1, 32, 0, len(pixels) + len(mask), 0, 0, 0, 0) + pixels + mask


def png(img):
    f = io.BytesIO()
    img.save(f, "PNG", optimize=True)
    return f.getvalue()


def main():
    svg = SVG.read_text(encoding="utf-8")
    images = [(n, draw(n, svg)) for n in SIZES]
    blobs = [(n, png(i) if n >= 128 else bmp(i)) for n, i in images]
    offset = 6 + 16 * len(blobs)
    head, body = struct.pack("<HHH", 0, 1, len(blobs)), b""
    for n, b in blobs:
        head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(b), offset + len(body))
        body += b
    OUT.parent.mkdir(exist_ok=True)
    OUT.write_bytes(head + body)
    print(f"{OUT}: {len(head) + len(body)} bytes")
    if len(sys.argv) > 1:  # a contact sheet, to look at
        sheet = Image.new("RGBA", (sum(n for n, _ in images) + 10 * len(images), 256), "#808080")
        x = 0
        for n, i in images:
            sheet.paste(i, (x, 0), i)
            x += n + 10
        sheet.save(sys.argv[1])


main()
