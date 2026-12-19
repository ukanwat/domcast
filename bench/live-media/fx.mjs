// Live media check on a self-served fixture: fps, glass-to-glass latency (canvas clock bars),
// A/V sync (flash vs beep), bandwidth. usage: node fx.mjs <viewerUrl> <page> <outDir> [seconds]
import { mkdirSync, writeFileSync } from "node:fs";
import { viewer, sleep, log } from "./lib.mjs";
const [vurl, page = "canvas.html", out = "out-fx", secs = "20"] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const v = await viewer(vurl);
const res = { page };
try {
  res.controlMs = await v.until("window.p && p.hasControl()", 30000);
  await v.ev(v.helpers);
  if (page === "stay") await sleep(3000); else {
  const target = page.startsWith("http") ? page : `http://127.0.0.1:8000/${page}`;
  await v.ev(`p.navigate(${JSON.stringify(target)})`);
  await v.until(`p.url().includes(${JSON.stringify(page.startsWith("http") ? new URL(page).hostname : page)}) && !p.loading()`, 30000);
  if (page.startsWith("http")) {
    await sleep(6000);
    // An EU consent dialog pauses the video: reject, then press play if the player shows "Play".
    const rej = await v.ev(`(() => { const b = [...__RD().querySelectorAll('button, a, tp-yt-paper-button')].find((e) => /^\\s*Reject all\\s*$/i.test(e.textContent || '') && e.getBoundingClientRect().width > 0); return b ? __pt(b) : null; })()`);
    if (rej) { await v.click(rej.x, rej.y); await sleep(4000); }
    const play = await v.ev(`(() => { const b = __RD().querySelector('.ytp-play-button'); const t = b && (b.getAttribute('data-title-no-tooltip') || b.getAttribute('aria-label') || b.getAttribute('title') || ''); return b && /^Play/i.test(t) ? __pt(b) : null; })()`);
    res.consent = !!rej; res.pressedPlay = !!play;
    if (play) { await v.click(play.x, play.y); }
    await sleep(4000);
  }
  }
  // Taps: frames shown (engine t, wall, flash pixel, clock bars) and audio runs (onset of a beep).
  await v.ev(`(() => {
    window.__V = []; window.__A = [];
    const el = () => __RD().querySelector('.html5-main-video') || [...__RD().querySelectorAll('canvas, img')].find((e) => e.getBoundingClientRect().width >= 300);
    const cv = document.createElement('canvas'); const cx = cv.getContext('2d', { willReadFrequently: true });
    window.__dcMediaTap = (k, t, wall, pcm) => {
      if (k === 'r') { (window.__R = window.__R || []).push({ t, wall, ctx: 0 }); return; }
      if (k === 'd') { (window.__D = window.__D || []).push({ t, wall }); return; }
      if (k === 'a') {
        // A beep's onset: the first loud sample after a quiet packet (the beep starts on a packet edge).
        let on = -1; for (let i = 0; i < pcm.length; i++) if (Math.abs(pcm[i]) > 0.03) { on = i; break; }
        const quiet = window.__lastQuiet !== false; window.__lastQuiet = on < 0;
        __A.push({ t, wall, on: on >= 0 && quiet ? wall + on / 48 : null }); return;
      }
      const e = el(); const m = e && /url\\("([^"]+)"\\)/.exec(getComputedStyle(e).backgroundImage);
      const rec = { t, wall, url: m && m[1] }; __V.push(rec);
      if (!m) return;
      const im = new Image(); im.src = m[1]; im.decode().then(() => {
        cv.width = im.naturalWidth; cv.height = im.naturalHeight; cx.drawImage(im, 0, 0);
        const W = cv.width / 640, H = cv.height / 360, px = (x, y) => cx.getImageData(Math.floor(x * W), Math.floor(y * H), 1, 1).data;
        const f = px(590, 50); rec.flash = f[0] > 200 && f[1] > 200 && f[2] > 200;
        let bits = 0; for (let i = 0; i < 24; i++) bits = bits * 2 + (px(i * 26 + 19, 320)[0] > 128 ? 1 : 0);
        rec.bars = bits; rec.w = cv.width; rec.h = cv.height;
      }).catch(() => {});
    };
    return 1; })()`);
  const t0 = Date.now();
  await sleep(+secs * 1000);
  const r = await v.ev(`(() => { const s = p.liveStats(); const tr = p.trace(); const kinds = {}; for (const a of tr.assets) { const k = a.mime; kinds[k] = kinds[k] || { n: 0, bytes: 0 }; kinds[k].n++; kinds[k].bytes += a.bytes; }
    return { stats: s, kinds, V: __V.map(({ url, ...x }) => x), A: __A, D: window.__D || [], R: window.__R || [], assetsTraced: tr.assets.length, firstAsset: tr.assets[0]?.first, lastAsset: tr.assets.at(-1)?.done }; })()`);
  res.stats = r.stats; res.kinds = r.kinds;
  const off = r.stats.clockOffsetMs, t0s = r.stats.t0Ms;
  const V = r.V.filter((x) => x.wall > t0 + 3000), A = r.A.filter((x) => x.wall > t0 + 3000);
  const span = (V.at(-1)?.wall - V[0]?.wall) / 1000;
  res.fps = V.length / span;
  res.frameSize = V.find((x) => x.w) && [V.find((x) => x.w).w, V.find((x) => x.w).h];
  const pct = (xs, q) => { const s = [...xs].sort((a, b) => a - b); return s.length ? +s[Math.min(s.length - 1, Math.floor(q * s.length))].toFixed(1) : null; };
  // Capture (engine t) to shown, in the server's clock.
  const cap = V.map((x) => x.wall + off - (t0s + x.t));
  res.captureToShownMs = { p50: pct(cap, 0.5), p95: pct(cap, 0.95), n: cap.length };
  const dec = r.D.filter((x) => x.wall > t0 + 3000).map((x) => x.wall + off - (t0s + x.t));
  res.captureToDecodedMs = { p50: pct(dec, 0.5), p95: pct(dec, 0.95), n: dec.length };
  const arr = r.R.filter((x) => x.wall > t0 + 3000).map((x) => x.wall + off - (t0s + x.t));
  res.captureToRunArrivedMs = { p50: pct(arr, 0.5), p95: pct(arr, 0.95), n: arr.length };
  const aud = A.map((x) => x.wall + off - (t0s + x.t));
  res.captureToHeardMs = { p50: pct(aud, 0.5), p95: pct(aud, 0.95), n: aud.length };
  // Page draw (clock bars, server clock) to shown.
  const g2g = V.filter((x) => x.bars !== undefined).map((x) => (((Math.round(x.wall + off) & 0xffffff) - x.bars) + 0x1000000) % 0x1000000).filter((d) => d < 20000);
  res.glassToGlassMs = { p50: pct(g2g, 0.5), p95: pct(g2g, 0.95), n: g2g.length };
  const flashes = V.filter((x) => x.flash).map((x) => x.wall);
  const beeps = A.filter((x) => x.on).map((x) => x.on);
  // Pair each flash with the nearest beep: drift = picture - sound (ms; + = picture late).
  const drift = flashes.map((f) => { let b = null; for (const x of beeps) if (b === null || Math.abs(x - f) < Math.abs(b - f)) b = x; return b === null ? null : f - b; }).filter((d) => d !== null && Math.abs(d) < 500);
  res.avSync = { flashes: flashes.length, beeps: beeps.length, driftMs: drift.map((d) => Math.round(d)), p50: pct(drift, 0.5) };
  res.audioRuns = A.length;
  const secsRun = (Date.now() - t0) / 1000;
  for (const k of Object.keys(res.kinds)) res.kinds[k].kBps = +(res.kinds[k].bytes / 1024 / secsRun).toFixed(1);
  await v.shot(`${out}/viewer.png`);
  log(JSON.stringify(res, null, 1));
  writeFileSync(`${out}/res.json`, JSON.stringify({ ...res, V: r.V, A: r.A.map(({ wall, on, t }) => ({ wall, on, t })) }, null, 1));
} catch (e) { log("ERR", e.message); } finally { v.close(); process.exit(0); }
