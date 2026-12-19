#!/usr/bin/env python3
"""domcast live lab scorecard: compares a real-browser run and a live run of the same script.

Per step, from each run's screencast frames cropped to the step's region:
  first   input -> first frame that differs from the frame before the input (ms)
  settle  input -> the frame from which the region stays at its final state (ms)
  flicker frames that revert (a block that had reached its final look leaves it again) or
          show a foreign state (a block that is the same before and after shows something else)
  final   share of 8 px blocks that differ between the real and live final frames
  effect  the DOM checkpoint after the step (live: the remote page) vs the real browser's
For live clicks, the stage timings from the player's trace and the page's handler log.

usage: score.py <realDir> <liveDir> [--json out.json] [--md out.md]
"""
import json, sys, statistics
from PIL import Image
import numpy as np

B = 8          # block size (CSS px)
T_CHANGE = 10  # mean |delta| per block (0-255) that counts as a change
T_STRONG = 24  # ... that counts for flicker / final mismatch (JPEG noise is ~2-4)
EFFECT_KEYS = ["path", "counter", "toggle", "modal", "tab", "jsMenu", "menuPicks", "picked", "rows", "form", "grow", "ovf", "inl", "drawer", "card", "frameClicks"]


def load(d):
    meta = json.load(open(f"{d}/meta.json"))
    frames = sorted((json.loads(l) for l in open(f"{d}/frames.jsonl")), key=lambda f: f["ts"])
    steps = [json.loads(l) for l in open(f"{d}/steps.jsonl")]
    return meta, frames, steps


class Run:
    def __init__(self, d):
        self.d = d
        self.meta, self.frames, self.steps = load(d)
        self.ts = [f["ts"] for f in self.frames]
        self.cache = {}

    def img(self, f):
        if f not in self.cache:
            if len(self.cache) > 400:
                self.cache.clear()
            self.cache[f] = np.asarray(Image.open(f"{self.d}/{f}").convert("RGB"), dtype=np.int16)
        return self.cache[f]

    def crop(self, f, reg):
        o = self.meta["off"]
        a = self.img(f["f"])
        x0, y0 = int(round(o["l"] + reg[0] * o["k"])), int(round(o["t"] + reg[1] * o["k"]))
        x1, y1 = int(round(o["l"] + reg[2] * o["k"])), int(round(o["t"] + reg[3] * o["k"]))
        c = a[max(0, y0):max(0, y1), max(0, x0):max(0, x1)]
        if abs(o["k"] - 1) > 0.01 and c.size:
            w, h = int(reg[2] - reg[0]), int(reg[3] - reg[1])
            c = np.asarray(Image.fromarray(c.astype(np.uint8)).resize((w, h)), dtype=np.int16)
        return c


def region(s, vw, vh):
    rs = [r for r in (s.get("r0"), s.get("r1")) if r]
    if not rs:
        return None
    l = max(0, min(r["l"] for r in rs) - 4); t = max(0, min(r["t"] for r in rs) - 4)
    r = min(vw, max(r["r"] for r in rs) + 4); b = min(vh, max(r["b"] for r in rs) + 4)
    if r - l < B or b - t < B:
        return None
    # Whole blocks only, so both runs cut the same grid.
    return (int(l), int(t), int(l + (r - l) // B * B), int(t + (b - t) // B * B))


def blocks(a, b):
    """Mean |a-b| per B x B block (2-D array)."""
    h = min(a.shape[0], b.shape[0]) // B * B
    w = min(a.shape[1], b.shape[1]) // B * B
    if h == 0 or w == 0:
        return np.zeros((0, 0))
    d = np.abs(a[:h, :w] - b[:h, :w]).mean(axis=2)
    return d.reshape(h // B, B, w // B, B).mean(axis=(1, 3))


def measure(run, s, reg):
    t_in = s.get("at") or s.get("press")
    win = s.get("window", 1500)
    i_before = max(0, np.searchsorted(run.ts, t_in, side="right") - 1)
    seq = [f for f in run.frames if t_in < f["ts"] <= t_in + win]
    before = run.frames[i_before]
    after = seq[-1] if seq else before
    cb = run.crop(before, reg)
    ca = run.crop(after, reg)
    ba = blocks(cb, ca)
    changing = ba > T_CHANGE
    out = {"first": None, "settle": 0 if not changing.any() else None, "revert": 0, "foreign": 0, "nframes": len(seq), "after": after["f"], "changed_blocks": int(changing.sum())}
    reached = np.zeros_like(changing)
    last_off = None
    for f in seq:
        c = run.crop(f, reg)
        db, da = blocks(cb, c), blocks(c, ca)
        if out["first"] is None and (db > T_CHANGE).any():
            out["first"] = round(f["ts"] - t_in)
        if (da > T_CHANGE).any():
            last_off = f
        rev = reached & (da > T_STRONG)
        foreign = (~changing) & (db > T_STRONG) & (da > T_STRONG)
        if rev.any():
            out["revert"] += 1
        if foreign.any():
            out["foreign"] += 1
        reached |= changing & (da <= T_CHANGE)
    if changing.any():
        if last_off is None:
            out["settle"] = out["first"]
        else:
            nxt = [f for f in seq if f["ts"] > last_off["ts"]]
            out["settle"] = round(nxt[0]["ts"] - t_in) if nxt else None
    return out, ca


def stages(s, clock_off):
    """Live: viewer send -> server recv -> dispatched -> page handler -> frame emit -> arrived -> applied -> painted (ms after send)."""
    tr = s.get("trace") or {}
    # A click's effect follows its release (the page's click handler).
    press = s.get("release") or s.get("press") or s.get("at")
    ins = [x for x in tr.get("inputs", []) if x["sent"] >= press - 3]
    if not ins:
        return None
    i = ins[0]
    log = (s.get("lab") or {}).get("log") or []
    evs = ("click",) if s.get("release") else ("pointerdown", "keydown", "jsmenu-open", "jsmenu-close", "route", "popstate")
    handler = [e["t"] - clock_off for e in log if e["ev"] in evs]
    h = min([t for t in handler if t >= i["sent"] - 50], default=None)
    fr = [f for f in tr.get("frames", []) if h is not None and f["emit"] >= h - 5]
    f = fr[0] if fr else None
    rel = lambda t: None if t is None else round(t - i["sent"])
    return {"recv": rel(i["recv"]), "disp": rel(i["disp"]), "page": rel(h), "emit": rel(f and f["emit"]), "arrived": rel(f and f["arrived"]), "applied": rel(f and f["applied"]), "painted": rel(f and f["painted"] or None)}


def main():
    real, live = Run(sys.argv[1]), Run(sys.argv[2])
    vw, vh = real.meta["W"], real.meta["H"]
    rows = []
    lsteps = {s["name"]: s for s in live.steps}
    clock_off = (live.meta.get("clock") or {}).get("off", 0)
    prev_real, prev_live = {}, {}
    for rs in real.steps:
        ls = lsteps.get(rs["name"])
        if not ls:
            continue
        reg = region(rs, vw, vh)
        if not reg:
            continue
        mr, ar = measure(real, rs, reg)
        ml, al = measure(live, ls, reg)
        fb = blocks(ar, al)
        # Mid-change: the real and live region 150 ms after the input (transitions in flight).
        def at(run, s, dt):
            t = (s.get("at") or s.get("press")) + dt
            i = max(0, np.searchsorted(run.ts, t, side="right") - 1)
            return run.crop(run.frames[i], reg)
        mb = blocks(at(real, rs, 150), at(live, ls, 150))
        mid = float((mb > T_CHANGE).mean()) if mb.size else 0.0
        final = float((fb > T_STRONG).mean()) if fb.size else 0.0
        la, ra = (ls.get("lab") or {}).get("lab") or {}, (rs.get("lab") or {}).get("lab") or {}
        # A missing effect: a key the real step changed that the live page does not have now.
        # (A key that differed before the step is a carried-over miss, not this step's.)
        missing = [k for k in EFFECT_KEYS if ra.get(k) != prev_real.get(k) and ra.get(k) != la.get(k)] if prev_real else [k for k in EFFECT_KEYS if ra.get(k) != la.get(k)]
        prev_real, prev_live = ra, la
        rows.append({"name": rs["name"], "kind": rs["kind"], "scope": rs.get("scope", "lab"), "real": mr, "live": ml, "final": round(final, 4), "mid": round(mid, 4), "missing": missing,
                     "live_state": {k: la.get(k) for k in missing}, "real_state": {k: ra.get(k) for k in missing},
                     "stages": stages(ls, clock_off) if ls["kind"] in ("click", "hover", "type", "nav") else None})

    def lag(r):
        a, b = r["live"]["settle"], r["real"]["settle"]
        if b is None:
            b = 0
        return None if a is None else a - b

    def severity(r):
        sev = 0
        if r["missing"]:
            sev += 1000
        sev += 40 * max(0, (r["live"]["revert"] + r["live"]["foreign"]) - (r["real"]["revert"] + r["real"]["foreign"]))
        l = lag(r)
        sev += 2000 if l is None and r["real"]["changed_blocks"] else max(0, l or 0) / 2
        sev += 300 * r["final"]
        return sev

    for r in rows:
        r["severity"] = round(severity(r))
    fmt = lambda v: "-" if v is None else str(v)
    lines = ["| # | step | scope | real first/settle ms | live first/settle ms | live flicker (rev/foreign) | real flicker | diff at +150 ms | final diff | missing effect | sev |", "|---|---|---|---|---|---|---|---|---|---|---|"]
    def miss(r):
        return ", ".join("%s: live %r real %r" % (k, r["live_state"][k], r["real_state"][k]) for k in r["missing"]) or "-"

    for i, r in enumerate(sorted(rows, key=lambda r: -r["severity"]), 1):
        lines.append(f"| {i} | {r['name']} | {r['scope']} | {fmt(r['real']['first'])}/{fmt(r['real']['settle'])} | {fmt(r['live']['first'])}/{fmt(r['live']['settle'])} | {r['live']['revert']}/{r['live']['foreign']} | {r['real']['revert']}/{r['real']['foreign']} | {r['mid']*100:.1f}% | {r['final']*100:.1f}% | {miss(r)} | {r['severity']} |")
    st = [r for r in rows if r["stages"] and r["kind"] == "click"]
    stage_lines = ["", "Live click stages (ms after the viewer sent the release; server times on the viewer clock; first visible is from the press):", "", "| step | recv | disp | page handler | frame emit | arrived | applied | painted | first visible |", "|---|---|---|---|---|---|---|---|---|"]
    for r in st:
        g = r["stages"]
        stage_lines.append(f"| {r['name']} | {fmt(g['recv'])} | {fmt(g['disp'])} | {fmt(g['page'])} | {fmt(g['emit'])} | {fmt(g['arrived'])} | {fmt(g['applied'])} | {fmt(g['painted'])} | {fmt(r['live']['first'])} |")

    def med(xs):
        xs = [x for x in xs if x is not None]
        return round(statistics.median(xs)) if xs else None

    lab_rows = [r for r in rows if r["scope"] == "lab"]
    summary = {
        "steps": len(rows),
        "lab_steps": len(lab_rows),
        "missing_effects_lab": sum(1 for r in lab_rows if r["missing"]),
        "missing_effects_all": sum(1 for r in rows if r["missing"]),
        "flicker_frames_live_lab": sum(r["live"]["revert"] + r["live"]["foreign"] for r in lab_rows),
        "flicker_frames_real_lab": sum(r["real"]["revert"] + r["real"]["foreign"] for r in lab_rows),
        "hover_settle_lag_median_ms": med([lag(r) for r in lab_rows if r["kind"] == "hover"]),
        "click_settle_lag_median_ms": med([lag(r) for r in lab_rows if r["kind"] == "click"]),
        "click_settle_lag_max_ms": max([lag(r) for r in lab_rows if r["kind"] == "click" and lag(r) is not None], default=None),
        "final_diff_lab_mean_pct": round(100 * sum(r["final"] for r in lab_rows) / max(1, len(lab_rows)), 2),
        "mid_diff_hover_mean_pct": round(100 * sum(r["mid"] for r in lab_rows if r["kind"] == "hover") / max(1, sum(1 for r in lab_rows if r["kind"] == "hover")), 2),
        "never_settled_lab": sum(1 for r in lab_rows if r["live"]["settle"] is None and r["real"]["changed_blocks"]),
    }
    card = ["# domcast live lab scorecard", "", f"real: {sys.argv[1]}  live: {sys.argv[2]}", "", "Summary (lab scope = clicks/hovers/typing on stable pages):", ""]
    card += [f"- {k}: {v}" for k, v in summary.items()]
    text = "\n".join(card + ["", "Steps, worst first (settle = time until the region holds its final state):", ""] + lines + stage_lines)
    print(text)
    args = sys.argv[3:]
    if "--json" in args:
        json.dump({"summary": summary, "rows": rows}, open(args[args.index("--json") + 1], "w"), indent=1)
    if "--md" in args:
        open(args[args.index("--md") + 1], "w").write(text + "\n")


if __name__ == "__main__":
    main()
