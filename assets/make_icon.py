"""Generates icon.ico and icon.png, a dark tile with a tricolor gauge. Run: python make_icon.py"""

import math
from pathlib import Path

from PIL import Image, ImageDraw

S = 1024
RED, YELLOW, GREEN = (255, 85, 85), (255, 215, 64), (102, 255, 102)

img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle((32, 32, S - 32, S - 32), radius=220, fill=(21, 24, 29, 255))

# Gauge arc runs clockwise from bottom-left (135°) over the top to bottom-right (405°).
cx, cy, r, width = S // 2, 580, 330, 120
box = (cx - r, cy - r, cx + r, cy + r)
for start, end, color in ((135, 225, RED), (225, 300, YELLOW), (300, 405, GREEN)):
    d.arc(box, start, end, fill=color, width=width)

# Needle points into the green band.
angle = math.radians(-35)
tip = (cx + 290 * math.cos(angle), cy + 290 * math.sin(angle))
d.line((cx, cy, *tip), fill=(235, 238, 242), width=90)
d.ellipse((tip[0] - 45, tip[1] - 45, tip[0] + 45, tip[1] + 45), fill=(235, 238, 242))
d.ellipse((cx - 95, cy - 95, cx + 95, cy + 95), fill=(235, 238, 242))

base = img.resize((256, 256), Image.LANCZOS)
sizes = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)]
base.save(Path(__file__).with_name("icon.ico"), sizes=sizes)

# The README shows this one, since GitHub doesn't reliably render .ico files.
base.save(Path(__file__).with_name("icon.png"))
