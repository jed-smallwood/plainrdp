#!/usr/bin/env python3
"""Turn a square app-icon image into PlainRDP's larger hicolor icons.

Usage: make icon SRC=path/to/image.png   (or: python3 tools/make-icon.py image.png)

If the image already has transparency it is just squared and resized. If it
is opaque with a solid dark background around a rounded-square tile (as
image generators often produce), the tile is found and cut out with smooth,
anti-aliased transparent corners.

The 16 and 32 px icons are simplified artwork made for those sizes, so this
doesn't write them.
"""

import os
import sys

from PIL import Image, ImageChops, ImageDraw, ImageStat

APP_ID = "io.github.jed_smallwood.PlainRDP"
SIZES = (512, 256, 128, 64, 48)
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "data", "icons", "hicolor")


def has_transparency(img: Image.Image) -> bool:
    return img.mode in ("RGBA", "LA") and img.getchannel("A").getextrema()[0] < 250


def cut_out_tile(src: Image.Image) -> Image.Image:
    rgb = src.convert("RGB")
    w, h = rgb.size
    bg = rgb.getpixel((2, 2))
    # Pixels that differ clearly from the corner (background) colour.
    diff = ImageChops.difference(rgb, Image.new("RGB", rgb.size, bg)).convert("L")
    thr = diff.point(lambda v: 255 if v > 22 else 0)

    # Tile edges from the middle row and column, which avoid most shadow.
    row = [thr.getpixel((x, h // 2)) for x in range(w)]
    col = [thr.getpixel((w // 2, y)) for y in range(h)]
    if 255 not in row or 255 not in col:
        sys.exit("couldn't find the icon tile; is the background a solid colour?")
    x0, x1 = row.index(255), w - row[::-1].index(255)
    y0, y1 = col.index(255), h - col[::-1].index(255)

    # Corner radius that best matches the tile's corners.
    s = min(x1 - x0, y1 - y0) // 3
    corners = [(x0, y0), (x1 - s, y0), (x0, y1 - s), (x1 - s, y1 - s)]

    def score(r: int) -> float:
        m = Image.new("L", rgb.size, 0)
        ImageDraw.Draw(m).rounded_rectangle((x0, y0, x1 - 1, y1 - 1), radius=r, fill=255)
        d = ImageChops.difference(m, thr)
        return sum(ImageStat.Stat(d.crop((cx, cy, cx + s, cy + s))).mean[0] for cx, cy in corners)

    radius = min(range(0, s, 2), key=score)

    # Anti-aliased mask drawn at 4x, inset slightly to drop the dark fringe.
    k = 4
    big = Image.new("L", (w * k, h * k), 0)
    ImageDraw.Draw(big).rounded_rectangle(
        ((x0 + 2) * k, (y0 + 2) * k, (x1 - 3) * k, (y1 - 3) * k),
        radius=max(radius - 2, 0) * k,
        fill=255,
    )
    out = rgb.convert("RGBA")
    out.putalpha(big.resize((w, h), Image.LANCZOS))

    # Square crop with a little padding, as GNOME icons have.
    side = max(x1 - x0, y1 - y0)
    half = side // 2 + round(side * 0.04)
    cx, cy = (x0 + x1) // 2, (y0 + y1) // 2
    print(f"tile {x0},{y0}-{x1},{y1}, corner radius {radius}px")
    return out.crop((cx - half, cy - half, cx + half, cy + half))


def squared(img: Image.Image) -> Image.Image:
    img = img.convert("RGBA")
    side = max(img.size)
    canvas = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    canvas.paste(img, ((side - img.width) // 2, (side - img.height) // 2))
    return canvas


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    src = Image.open(sys.argv[1])
    icon = squared(src) if has_transparency(src) else cut_out_tile(src)
    for n in SIZES:
        d = os.path.join(OUT, f"{n}x{n}", "apps")
        os.makedirs(d, exist_ok=True)
        icon.resize((n, n), Image.LANCZOS).save(os.path.join(d, f"{APP_ID}.png"), optimize=True)
    print(f"wrote {len(SIZES)} sizes to {os.path.normpath(OUT)}; run `make install` to use them")


if __name__ == "__main__":
    main()
