#!/usr/bin/env python3
"""Denizli Garaj USB Paylaşım — uygulama ikonu üretici.

1024 px master → assets/app-256.png + assets/app.ico (16..256).
Tasarım: mavi gradyan yuvarlatılmış kare + beyaz USB üç-diş (trident) — paylaşılan
donanımı simgeler; ok uçları "ağa aktarım" hissi verir.
"""
import os
from PIL import Image, ImageDraw

S = 1024
SS = 2          # 2048 px üzerine çiz, sonra 1024'e indir (kenar yumuşatma)
W = S * SS
R = 232 * SS    # köşe yarıçapı

TOP = (86, 148, 255)      # #5694FF
BOT = (30, 72, 200)       # #1E48C8


def P(x, y):
    return (x * SS, y * SS)


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    assets = os.path.join(here, "assets")

    # 1) dikey gradyan
    grad = Image.new("RGBA", (W, W))
    gd = ImageDraw.Draw(grad)
    for y in range(W):
        t = y / (W - 1)
        # hafif еğim: üst-sol daha açık
        col = tuple(int(TOP[i] + (BOT[i] - TOP[i]) * t) for i in range(3)) + (255,)
        gd.line([(0, y), (W, y)], fill=col)

    # 2) yuvarlatılmış kare maskesi
    mask = Image.new("L", (W, W), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, W - 1, W - 1], radius=R, fill=255)

    img = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)
    d = ImageDraw.Draw(img)

    WHT = (255, 255, 255, 255)
    DY = 20

    def Y(y):
        return y + DY

    def circ(x, y, r, col=WHT):
        d.ellipse([P(x - r, y - r), P(x + r, y + r)], fill=col)

    def line(pts, w):
        d.line([P(*p) for p in pts], fill=WHT, width=int(w * SS), joint="curve")
        for p in pts:
            circ(p[0], p[1], w / 2)

    # --- USB trident (simetrik: iki dal aynı noktadan, aynı açıda) ---
    line([(512, Y(700)), (512, Y(330))], 50)
    d.polygon([P(512, Y(206)), P(444, Y(338)), P(580, Y(338))], fill=WHT)
    circ(512, Y(706), 62)

    line([(512, Y(560)), (370, Y(466)), (370, Y(372))], 44)
    d.rounded_rectangle([P(370 - 50, Y(316) - 50), P(370 + 50, Y(316) + 50)], radius=int(16 * SS), fill=WHT)

    line([(512, Y(560)), (654, Y(466)), (654, Y(372))], 44)
    circ(654, Y(316), 50)

    # 4) 1024'e indir
    out = img.resize((S, S), Image.LANCZOS)

    # iç ince çerçeve (beyaz %12) — koyu zeminlerde de seçilsin
    ov = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    od = ImageDraw.Draw(ov)
    od.rounded_rectangle([3, 3, S - 4, S - 4], radius=230, outline=(255, 255, 255, 34), width=6)
    out = Image.alpha_composite(out, ov)

    out.save(os.path.join(assets, "app-1024.png"))
    out.resize((256, 256), Image.LANCZOS).save(os.path.join(assets, "app-256.png"))
    out.save(os.path.join(assets, "app.ico"),
             sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (24, 24), (16, 16)])
    print("yazıldı:", os.path.join(assets, "app.ico"))


if __name__ == "__main__":
    main()
