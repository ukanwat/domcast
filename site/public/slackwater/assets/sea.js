// A ship in the approach channel, seen from the side: what the tide leaves under her keel.
import { CHANNEL, KEEP, tide, clearance, clock, fit, tone } from "/domcast/slackwater/assets/tide.js";
const mix = (n, a) => `color-mix(in srgb, ${tone(n)} ${a}%, transparent)`;

export function mountSea(sea, D, H, track) {
  const canvas = sea.querySelector("canvas"), read = sea.querySelector(".read");
  let d = +D.value, h = +H.value, raf = 0, stir = 0, clockT = 0; // stir: how lively the water is, 0 at rest
  function draw() {
    const { g, w, h: hh } = fit(canvas), dark = getComputedStyle(document.documentElement).colorScheme === "dark", slim = w < 520;
    const bed = hh - 58, m = (hh - (slim ? 246 : 196)) / 10.2, y = (v) => bed - v * m;
    const top = y(CHANNEL + tide(h)), gap = clearance(h, d), low = gap < KEEP, sit = Math.min(top + d * m, bed), deck = sit - (d + 2.5) * m;
    const ink = dark ? "#c7d5dd" : "#10222e", hullC = low ? tone("mag") : ink, L = w * (slim ? 0.14 : 0.27), R = w * (slim ? 0.86 : 0.87), W = R - L;
    const line = (c, lw, f) => { g.strokeStyle = c; g.lineWidth = lw; g.beginPath(); f(); g.stroke(); }, box = (c, x, yy, ww, h2, r = 0) => { g.fillStyle = c; g.beginPath(); g.roundRect(x, yy, ww, h2, r); g.fill(); };
    const ripple = (x, k) => Math.sin(x / 46 + clockT * 2.4 + k) * 2.6 * stir + Math.sin(x / 19 - clockT * 3 + k) * 1.1 * stir;
    const water = (level, c, k) => { g.fillStyle = c; g.beginPath(); g.moveTo(0, hh); for (let x = 0; x <= w + 6; x += 6) g.lineTo(x, level + ripple(x, k)); g.lineTo(w, hh); g.closePath(); g.fill(); };
    // far shore, with its lighthouse
    const shore = y(CHANNEL + 3.1);
    g.fillStyle = mix("ink-3", 20); g.beginPath(); g.moveTo(w * 0.52, hh); g.lineTo(w * 0.52, shore - 6);
    for (const [px, py] of [[0.58, 16], [0.64, 13], [0.71, 27], [0.78, 24], [0.85, 38], [0.93, 34], [1, 46]]) g.lineTo(w * px, shore - py);
    g.lineTo(w, hh); g.closePath(); g.fill();
    g.fillStyle = mix("ink-3", 42); const lx = w * 0.945; g.beginPath(); g.moveTo(lx - 5, shore - 34); g.lineTo(lx - 3, shore - 74); g.lineTo(lx + 3, shore - 74); g.lineTo(lx + 5, shore - 34); g.fill(); g.fillRect(lx - 4.5, shore - 77, 9, 2.5); g.fillRect(lx - 2.5, shore - 84, 5, 7);
    // water: a back swell, then the body, deeper towards the bed
    water(top - 5, mix("shoal", 60), 2);
    const body = g.createLinearGradient(0, top, 0, bed); body.addColorStop(0, tone("shoal-2")); body.addColorStop(1, tone("shoal")); water(top, body, 0);
    // depth scale
    g.font = '450 11px "Geist Mono"'; g.textBaseline = "middle";
    for (let v = 0; v <= 10; v++) { const yy = y(v); if (yy < top + 6) break; line(mix("ink-3", 60), 1, () => { g.moveTo(0, Math.round(yy) + 0.5); g.lineTo(v % 5 ? 7 : 13, Math.round(yy) + 0.5); }); if (v && v % 5 === 0) { g.fillStyle = tone("ink-3"); g.textAlign = "left"; g.fillText(`${v} m`, 19, yy); } }
    // rudder and propeller, behind the hull
    const wl = Math.max(26, sit - top);
    g.fillStyle = low ? tone("hatch") : tone("under");
    g.beginPath(); g.moveTo(L + 4, top + wl * 0.5); g.lineTo(L + 24, top + wl * 0.42); g.lineTo(L + 24, sit - 5); g.lineTo(L + 6, sit - 5); g.closePath(); g.fill();
    g.fillStyle = dark ? "#c0a35e" : "#b08d3c"; for (const s of [-1, 1]) { g.beginPath(); g.ellipse(L + 30, sit - wl * 0.2 + s * wl * 0.085, 3, wl * 0.085, 0, 0, 7); g.fill(); } g.fillRect(L + 29, sit - wl * 0.2 - 2, 12, 4);
    // containers, three high amidships
    const x0 = L + Math.max(70, W * 0.2), x1 = R - W * 0.12, bays = slim ? 7 : 11, bw = (x1 - x0) / bays, bh = Math.max(7, Math.min(11, W / 50));
    const cols = [tone("hull"), tone("edge"), tone("under"), tone("deep"), ink];
    for (let i = 0; i < bays; i++) for (let k = 0; k < [2, 3, 4, 4, 3, 4, 4, 3, 3, 2, 1][i]; k++) {
      const c = (i * 7 + k * 5 + ((i * k) % 3)) % 11, bx = x0 + i * bw, by = deck - 3 - (k + 1) * (bh + 1);
      box(c === 4 ? tone("mag") : cols[c % 5 === 4 && c !== 9 ? 1 : c % 5], bx, by, bw - 2.5, bh, 1);
      if (bw > 26) line(mix("paper", 34), 1, () => { for (let q = 1; q < 6; q++) { const rx = Math.round(bx + (q * (bw - 2.5)) / 6) + 0.5; g.moveTo(rx, by + 2); g.lineTo(rx, by + bh - 2); } });
    }
    // the house aft: decks, bridge wings, windows, funnel, mast
    const hx = L + 13, hw = Math.min(46, W * 0.12), dk = Math.max(9, Math.min(12, W / 42));
    box(hullC, hx - 6, deck - dk * 1.5, 11, dk * 1.6); box(low ? ink : tone("mag"), hx - 6, deck - dk * 2.5, 11, dk * 0.55); box(hullC, hx - 6, deck - dk * 2, 11, dk * 0.55); box(hullC, hx - 6, deck - dk * 3, 11, dk * 0.55, 1); // funnel with its band
    for (let f = 0; f < 4; f++) box(tone(f % 2 ? "hull" : "paper"), hx + 8, deck - dk * (f + 1), hw - f * 2, dk + 0.5);
    line(tone("edge"), 1, () => g.rect(hx + 8.5, deck - dk * 4 + 0.5, hw - 1, dk * 4));
    g.fillStyle = ink; for (let f = 0; f < 3; f++) for (let q = 0; q < 4; q++) g.fillRect(hx + 14 + q * ((hw - 14) / 4), deck - dk * (f + 1) + dk * 0.35, 3.5, 3);
    box(tone("paper"), hx + 2, deck - dk * 5, hw + 10, dk, 1.5); line(tone("edge"), 1, () => g.roundRect(hx + 2.5, deck - dk * 5 + 0.5, hw + 9, dk - 1, 1.5)); box(ink, hx + 7, deck - dk * 4.72, hw + 1, dk * 0.42, 1);
    line(ink, 1.5, () => { g.moveTo(hx + hw * 0.55, deck - dk * 5); g.lineTo(hx + hw * 0.55, deck - dk * 7); g.moveTo(hx + hw * 0.55 - 7, deck - dk * 6.2); g.lineTo(hx + hw * 0.55 + 7, deck - dk * 6.2); });
    // foremast
    line(ink, 1.5, () => { g.moveTo(R - 4, deck - 8); g.lineTo(R - 4, deck - dk * 3.4); });
    // hull
    const hull = () => { g.beginPath(); g.moveTo(L - 4, deck - 3); g.lineTo(R - W * 0.1, deck - 3); g.quadraticCurveTo(R - W * 0.06, deck - 3, R - W * 0.05, deck - 10); g.lineTo(R + 33, deck - 16);
      g.bezierCurveTo(R + 19, deck + 10, R + 6, top - 12, R + 4, top + wl * 0.3); g.bezierCurveTo(R + 3, top + wl * 0.52, R + 27, top + wl * 0.5, R + 27, top + wl * 0.72); g.bezierCurveTo(R + 27, sit - 3, R + 10, sit, R - 12, sit);
      g.lineTo(L + W * 0.17, sit); g.bezierCurveTo(L + W * 0.1, sit, L + W * 0.09, top + wl * 0.42, L + 8, top + wl * 0.3); g.bezierCurveTo(L - 2, top + wl * 0.2, L - 3, top - 4, L - 4, deck - 3); g.closePath(); };
    const paint = g.createLinearGradient(0, deck, 0, top); paint.addColorStop(0, hullC); paint.addColorStop(1, low || dark ? hullC : "#1b3442");
    hull(); g.fillStyle = paint; g.fill();
    g.save(); hull(); g.clip();
    const under = g.createLinearGradient(0, top, 0, sit); under.addColorStop(0, low ? tone("hatch") : tone("under")); under.addColorStop(1, low ? tone("mag-2") : tone("deep"));
    g.fillStyle = under; g.beginPath(); g.moveTo(0, hh); for (let x = 0; x <= w; x += 6) g.lineTo(x, top + 4 + ripple(x, 0)); g.lineTo(w, hh); g.fill();
    g.fillStyle = low ? tone("paper") : tone("mag"); g.beginPath(); for (let x = 0; x <= w; x += 6) g.lineTo(x, top + 1 + ripple(x, 0)); for (let x = w; x >= 0; x -= 6) g.lineTo(x, top + 4 + ripple(x, 0)); g.fill(); // boot-topping
    line(mix("paper", 26), 1, () => { g.moveTo(L, deck + 3.5); g.lineTo(R + 30, deck + 3.5); });
    line(mix(dark ? "ink" : "paper", 20), 1, () => { for (const f of [0.33, 0.62]) { g.moveTo(L, top + wl * f); g.lineTo(R + 30, top + wl * f); } });
    // her name, and draught marks at the stem
    const free = top - deck;
    g.fillStyle = low ? tone("paper") : tone("on"); g.textAlign = "right"; if (free > 20) { g.font = `560 ${Math.min(13, free * 0.42).toFixed(1)}px Geist`; g.letterSpacing = "1.4px"; g.fillText("HALCYON REACH", R - W * 0.05, deck + free * 0.52); g.letterSpacing = "0px"; }
    g.font = '500 9.5px "Geist Mono"'; g.fillStyle = tone(dark ? "ink" : "paper"); for (let v = 2; v <= Math.floor(d) + 1; v++) { const yy = sit - v * m; if (yy > top + 9 && yy < sit - 6) g.fillText(String(v), R - 4, yy); }
    // Plimsoll mark
    const px = L + W * 0.5, py = top + 20; line(tone(dark ? "ink" : "paper"), 1.25, () => { g.arc(px, py, 5.5, 0, 7); g.moveTo(px - 10, py); g.lineTo(px + 10, py); });
    g.restore();
    // the surface, broken by the hull; a channel buoy ahead of her
    line(tone("water"), 1.5, () => { for (const [a, b] of [[0, L - 1], [R + 6, w]]) for (let x = a; x <= b; x += 6) (x === a ? g.moveTo : g.lineTo).call(g, x, top + ripple(x, 0)); });
    if (!slim) { const bx = w * 0.955, by = top + ripple(bx, 0); g.fillStyle = tone("mag"); g.beginPath(); g.moveTo(bx - 8, by + 4); g.lineTo(bx - 3.5, by - 15); g.lineTo(bx + 3.5, by - 15); g.lineTo(bx + 8, by + 4); g.fill(); g.fillRect(bx - 3, by - 23, 6, 6); line(mix("ink-3", 70), 1, () => { g.moveTo(bx, by + 4); g.lineTo(bx - 4, bed - 6); }); }
    // the channel bed: sand over clay
    const sand = (o, c) => { g.fillStyle = c; g.beginPath(); g.moveTo(0, hh); g.lineTo(0, bed - 34 + o); g.bezierCurveTo(w * 0.07, bed - 30 + o, w * 0.1, bed + o, w * 0.2, bed + o); g.lineTo(w * 0.91, bed + o); g.bezierCurveTo(w * 0.955, bed + o, w * 0.965, bed - 14 + o, w, bed - 17 + o); g.lineTo(w, hh); g.closePath(); g.fill(); };
    sand(0, tone("bed")); sand(17, mix("land", 100)); g.globalAlpha = dark ? 0.25 : 0.1; sand(17, tone("ink")); g.globalAlpha = 1;
    g.fillStyle = mix("ink", dark ? 22 : 16); for (let i = 0; i < 46; i++) { const sx = w * (0.22 + ((i * 37) % 68) / 100); g.fillRect(sx, bed + 5 + ((i * 13) % 9), 1.6, 1.6); }
    // what's left under the keel
    if (gap > 0.05) { const x = L + W * 0.5; line(tone("mag"), 2, () => { g.moveTo(x, sit + 1); g.lineTo(x, bed - 1); g.moveTo(x - 7, sit + 1); g.lineTo(x + 7, sit + 1); g.moveTo(x - 7, bed - 1); g.lineTo(x + 7, bed - 1); }); }
    read.classList.toggle("low", low);
    read.querySelector("b").textContent = gap <= 0 ? "Aground" : `${gap.toFixed(1)} m`;
    read.querySelector("span").textContent = gap <= 0 ? `Short by ${(-gap).toFixed(1)} m` : low ? "under the keel. Wait." : "under the keel";
    document.getElementById("draught-o").textContent = `${(+D.value).toFixed(1)} m`; document.getElementById("hour-o").textContent = clock(+H.value);
  }
  // The ship and the water ease to where the sliders are; the ripples die down after them.
  let last = 0;
  const ease = (t) => {
    const dt = Math.min(0.05, last ? (t - last) / 1000 : 0.016); last = t; clockT += dt;
    d += (D.value - d) * 0.16; h += (H.value - h) * 0.16;
    const near = Math.abs(D.value - d) + Math.abs(H.value - h) < 0.004;
    stir = near ? Math.max(0, stir - dt * 0.9) : Math.min(1, stir + dt * 4);
    if (near) { d = +D.value; h = +H.value; }
    draw();
    if (near && !stir) { raf = 0; last = 0; clockT = 0; } else raf = requestAnimationFrame(ease);
  };
  for (const r of [D, H]) r.addEventListener("input", () => { raf ||= requestAnimationFrame(ease); });
  new ResizeObserver(draw).observe(canvas);
  document.addEventListener("themechange", draw);
  document.fonts.load('500 10px "Geist Mono"').then(draw);
  draw();
  // The first time she comes into view, one tide passes under her and settles.
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const end = +H.value;
  new IntersectionObserver((e, o) => {
    if (!e[0].isIntersecting) return;
    o.disconnect();
    let t0 = null, mine = true;
    for (const r of [D, H]) r.addEventListener("pointerdown", () => (mine = false), { once: true });
    const f = (t) => { t0 ??= t; const u = Math.min(1, (t - t0) / 2800), v = u < 0.5 ? 2 * u * u : 1 - (2 - 2 * u) ** 2 / 2; if (!mine) return; H.value = u === 1 ? end : end + 12.42 * v; if (u === 1) h = end; track(H); raf ||= requestAnimationFrame(ease); if (u < 1) requestAnimationFrame(f); };
    requestAnimationFrame(f);
  }, { threshold: 0.6 }).observe(sea);
}
