"""The program icon (assets/icon.ico): a road into a sunset, drawn from scratch (no game art).
Usage: python3 make_icon.py <out> -> <out>.ico, <out>.png (256) and <out>_preview.png. Needs Pillow."""
import math, sys
from PIL import Image, ImageDraw, ImageFilter

S = 1024
out = sys.argv[1]

def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))

# sky: sunset gradient
img = Image.new("RGBA", (S, S))
top, mid, bot = (38, 20, 92), (226, 64, 74), (255, 170, 60)
for y in range(S):
    t = y / (S - 1)
    c = lerp(top, mid, t / 0.55) if t < 0.55 else lerp(mid, bot, (t - 0.55) / 0.45)
    ImageDraw.Draw(img).line([(0, y), (S, y)], fill=c + (255,))
d = ImageDraw.Draw(img)
# sun
horizon = int(S * 0.52)
sun = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ds = ImageDraw.Draw(sun)
cx, r = int(S * 0.5), int(S * 0.24)
ds.ellipse([cx - r, horizon - r, cx + r, horizon + r], fill=(255, 214, 102, 255))
# stripes cut through the sun's lower half
for k in range(5):
    yy = horizon - int(r * 0.15) + k * int(r * 0.2)
    ds.rectangle([cx - r, yy, cx + r, yy + int(r * 0.06) + k * 4], fill=(0, 0, 0, 0))
img.alpha_composite(sun)
# hills
d = ImageDraw.Draw(img)
hills = [(0, horizon - 60), (180, horizon - 140), (330, horizon - 70), (470, horizon - 120), (640, horizon - 40), (820, horizon - 110), (S, horizon - 50), (S, horizon), (0, horizon)]
d.polygon(hills, fill=(70, 24, 84, 255))
# ground
d.rectangle([0, horizon, S, S], fill=(28, 14, 46, 255))

# road: a curve from the bottom (wide) to the horizon (narrow), bending right
def centre(t):
    # t 0 = near (bottom), 1 = far (horizon)
    x0, x1 = S * 0.40, S * 0.56
    bend = math.sin(t * math.pi) * S * 0.30
    x = x0 + (x1 - x0) * t + bend
    y = S * 1.02 + (horizon - S * 1.02) * (1 - (1 - t) ** 1.6)
    return x, y

def width(t):
    return S * 1.05 * (1 - t) ** 1.35 + 8

N = 200
left, right = [], []
for i in range(N + 1):
    t = i / N * 0.985
    x, y = centre(t)
    w = width(t)
    left.append((x - w / 2, y))
    right.append((x + w / 2, y))
d.polygon(left + right[::-1], fill=(250, 246, 240, 255))  # white edges
left2, right2 = [], []
for i in range(N + 1):
    t = i / N * 0.985
    x, y = centre(t)
    w = width(t) * 0.80
    left2.append((x - w / 2, y))
    right2.append((x + w / 2, y))
d.polygon(left2 + right2[::-1], fill=(52, 50, 66, 255))  # asphalt
# centre dashes
for k in range(7):
    a, b = k / 7, k / 7 + 0.07
    if b > 0.95:
        break
    pts_l, pts_r = [], []
    for i in range(11):
        t = a + (b - a) * i / 10
        x, y = centre(t)
        w = width(t) * 0.05
        pts_l.append((x - w, y))
        pts_r.append((x + w, y))
    d.polygon(pts_l + pts_r[::-1], fill=(255, 205, 60, 255))

# rounded-square mask
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle([0, 0, S - 1, S - 1], radius=int(S * 0.2), fill=255)
img.putalpha(mask)

sizes = [256, 128, 64, 48, 32, 24, 16]
frames = [img.resize((n, n), Image.LANCZOS) for n in sizes]
img.resize((256, 256), Image.LANCZOS).save(out + ".png")
frames[0].save(out + ".ico", sizes=[(n, n) for n in sizes], append_images=frames[1:])
# preview: all sizes side by side on grey
prev = Image.new("RGBA", (256 + 128 + 64 + 48 + 32 + 24 + 16 + 80, 270), (90, 90, 90, 255))
x = 5
for f in frames:
    prev.alpha_composite(f, (x, 5))
    x += f.size[0] + 10
prev.save(out + "_preview.png")
