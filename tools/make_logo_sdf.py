"""Turn assets/claude.svg into a signed distance field the overlay shader samples.

Output: assets/logo.r16, 512x512 little-endian u16. The texture spans [-2, 2] in units of the
logo's half extent, and 0..65535 maps to a distance of -2..2 in the same units (negative inside).
"""
import re, sys
import numpy as np
from PIL import Image, ImageDraw
from scipy.ndimage import distance_transform_edt

root = sys.argv[1]
d = re.search(r' d="([^"]+)"', open(f"{root}/assets/claude.svg").read()).group(1)
tok = re.findall(r"[a-zA-Z]|[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:e[-+]?\d+)?", d)
i, x, y, sx, sy, cmd = 0, 0.0, 0.0, 0.0, 0.0, None
polys, cur = [], []
def num():
    global i
    v = float(tok[i]); i += 1
    return v
while i < len(tok):
    if tok[i].isalpha():
        cmd = tok[i]; i += 1
        if cmd in "zZ":
            polys.append(cur); cur = []; x, y = sx, sy
            continue
    rel = cmd.islower(); c = cmd.lower()
    bx, by = (x, y) if rel else (0.0, 0.0)
    if c == "m":
        if cur: polys.append(cur)
        x, y = bx + num(), by + num(); sx, sy = x, y; cur = [(x, y)]
        cmd = "l" if rel else "L"
    elif c == "l":
        x, y = bx + num(), by + num(); cur.append((x, y))
    elif c == "h":
        x = bx + num(); cur.append((x, y))
    elif c == "v":
        y = by + num(); cur.append((x, y))
    elif c == "c":
        p = [(bx + num(), by + num()) for _ in range(3)]
        x0, y0 = x, y
        for t in np.linspace(0, 1, 17)[1:]:
            u = 1 - t
            cur.append((u**3*x0 + 3*u*u*t*p[0][0] + 3*u*t*t*p[1][0] + t**3*p[2][0],
                        u**3*y0 + 3*u*u*t*p[0][1] + 3*u*t*t*p[1][1] + t**3*p[2][1]))
        x, y = p[2]
    else:
        raise SystemExit(f"unhandled path command {cmd}")
if cur: polys.append(cur)
R = 4096
img = Image.new("L", (R, R), 0); dr = ImageDraw.Draw(img)
for p in polys:
    dr.polygon([((px - 12) / 12 * R / 4 + R / 2, (py - 12) / 12 * R / 4 + R / 2) for px, py in p], fill=255)
m = np.asarray(img) > 127
sd = (distance_transform_edt(~m) - distance_transform_edt(m)) / (R / 4)
k = R // 512
sd = sd.reshape(512, k, 512, k).mean((1, 3))
(np.clip((sd + 2) / 4, 0, 1) * 65535).round().astype("<u2").tofile(f"{root}/assets/logo.r16")
print("ok", len(polys), sd.min(), sd.max(), m.mean())
