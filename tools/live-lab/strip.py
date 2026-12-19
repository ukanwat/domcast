#!/usr/bin/env python3
"""Filmstrip of one step: the region in every frame from the input to the window end, real on
top, live below, each labelled with ms after the input. usage: strip.py <realDir> <liveDir> <step substring> <out.png>"""
import sys, json
from PIL import Image, ImageDraw
sys.path.insert(0, __import__("os").path.dirname(__file__))
from score import Run, region, measure  # noqa: E402

real, live = Run(sys.argv[1]), Run(sys.argv[2])
name = sys.argv[3]
rs = next(s for s in real.steps if name in s["name"])
ls = next(s for s in live.steps if s["name"] == rs["name"])
reg = region(rs, real.meta["W"], real.meta["H"])
rows = []
for run, s in ((real, rs), (live, ls)):
    t = s.get("at") or s.get("press")
    i0 = max(0, sum(1 for x in run.ts if x <= t) - 1)
    fs = [run.frames[i0]] + [f for f in run.frames if t < f["ts"] <= t + s.get("window", 1500)]
    tiles = []
    for f in fs[:24]:
        c = Image.fromarray(run.crop(f, reg).astype("uint8"))
        d = ImageDraw.Draw(c)
        d.rectangle([0, 0, 60, 14], fill="black")
        d.text((2, 1), f"{round(f['ts'] - t)}", fill="yellow")
        tiles.append(c)
    rows.append(tiles)
w, h = reg[2] - reg[0], reg[3] - reg[1]
scale = min(1.0, 2400 / (w * max(len(r) for r in rows)))
tw, th = int(w * scale), int(h * scale)
out = Image.new("RGB", (tw * max(len(r) for r in rows), th * 2 + 4), "red")
for y, r in enumerate(rows):
    for x, c in enumerate(r):
        out.paste(c.resize((tw, th)), (x * tw, y * (th + 4)))
out.save(sys.argv[4])
print(sys.argv[4], len(rows[0]), len(rows[1]), reg)
