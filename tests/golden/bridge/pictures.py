#!/usr/bin/env python3
# Draws the pictures of the bridge frame tests once, with Pillow:
#   python3 tests/golden/bridge/pictures.py
# They are kept in the repository; this is how they were made.
import math, sys
from PIL import Image
import os
here = os.path.dirname(os.path.abspath(__file__))
theme = os.path.join(here, "../../vm/esp/EFI/catnip/themes/mlem-vm")
# The theme's handoff picture: a ring and a dot, with soft edges, on transparency.
def logo(size):
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = im.load()
    c = (size - 1) / 2
    for y in range(size):
        for x in range(size):
            d = math.hypot(x - c, y - c) / (size / 2)
            # ring between 0.62 and 0.92, dot below 0.3, edges a few pixels soft
            def soft(edge, inside):
                t = (edge - d) * size / 6 if inside else (d - edge) * size / 6
                return max(0.0, min(1.0, t + 0.5))
            ring = min(soft(0.92, True), soft(0.62, False))
            dot = soft(0.30, True)
            a = max(ring, dot)
            if a <= 0:
                continue
            r, g, b = (245, 194, 231) if dot >= ring else (137, 180, 250)
            # a gradient of alpha across the ring, to try every value
            if ring > dot:
                a *= 0.35 + 0.65 * (x / (size - 1))
            px[x, y] = (r, g, b, round(a * 255))
    return im
logo(160).save(f"{theme}/logo.png")
logo(320).save(f"{theme}/logo@2x.png")
# The firmware's logo: an opaque 24-bit BMP, as OVMF's.
w, h = 193, 58
im = Image.new("RGB", (w, h), (0, 0, 0))
px = im.load()
for y in range(h):
    for x in range(w):
        if (x // 12 + y // 12) % 2 == 0:
            px[x, y] = (200 + x % 50, 30 + y * 3, 90)
im.save(os.path.join(here, "firmware-logo.bmp"))
