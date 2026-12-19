// The harbour in three dimensions: raw WebGL, no library. Quays, water and every ship that is
// alongside at the chosen hour, floating at that hour's tide. The camera swings in once and stops.
import { NOW, berths, ships, tide } from "/domcast/slackwater/assets/harbour.js";
import { tone } from "/domcast/slackwater/assets/tide.js";

const VS = "attribute vec3 p,n;attribute vec3 c;uniform mat4 m;uniform float t;varying vec3 v,w;varying vec3 k;void main(){vec3 q=p;gl_Position=m*vec4(q,1.);v=n;w=q;k=c;}";
const FS = "precision mediump float;varying vec3 v,w,k;uniform vec3 sky;uniform float sea,dark;void main(){vec3 n=normalize(v);float d=max(dot(n,normalize(vec3(-.45,.8,.35))),0.);vec3 c=k*(.56+.5*d);if(k.b<0.){float r=sin(w.x*3.1+w.z*1.2+sin(w.z*2.3)*.8)*.5+sin(w.x*1.7-w.z*4.3)*.5;c=mix(sky,-k,.8)+.014*r*(1.-smoothstep(10.,46.,length(w.xz)));}float f=clamp((length(w.xz)-34.)/46.,0.,1.);gl_FragColor=vec4(mix(c,sky,f*f),1.);}";
const rgb = (n) => { const h = tone(n).replace("#", ""), s = h.length === 3 ? [...h].map((x) => x + x).join("") : h; return [0, 2, 4].map((i) => parseInt(s.slice(i, i + 2), 16) / 255); };
const mul = (a, b) => { const o = new Float32Array(16); for (let i = 0; i < 4; i++) for (let j = 0; j < 4; j++) for (let k = 0; k < 4; k++) o[j * 4 + i] += a[k * 4 + i] * b[j * 4 + k]; return o; };
function camera(eye, at, aspect) {
  const sub = (a, b) => a.map((x, i) => x - b[i]), norm = (a) => { const l = Math.hypot(...a); return a.map((x) => x / l); }, cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]], dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const z = norm(sub(eye, at)), x = norm(cross([0, 1, 0], z)), y = cross(z, x), f = 1 / Math.tan(0.36), near = 1, far = 200;
  return mul(new Float32Array([f / aspect, 0, 0, 0, 0, f, 0, 0, 0, 0, (far + near) / (near - far), -1, 0, 0, (2 * far * near) / (near - far), 0]), new Float32Array([x[0], y[0], z[0], 0, x[1], y[1], z[1], 0, x[2], y[2], z[2], 0, -dot(x, eye), -dot(y, eye), -dot(z, eye), 1]));
}

export function mountModel(canvas, range, out) {
  const gl = canvas.getContext("webgl", { antialias: true, alpha: false, preserveDrawingBuffer: true });
  if (!gl) { canvas.replaceWith("This view needs WebGL."); return () => {}; }
  const prog = gl.createProgram();
  for (const [t, s] of [[gl.VERTEX_SHADER, VS], [gl.FRAGMENT_SHADER, FS]]) { const h = gl.createShader(t); gl.shaderSource(h, s); gl.compileShader(h); gl.attachShader(prog, h); }
  gl.linkProgram(prog); gl.useProgram(prog); gl.enable(gl.DEPTH_TEST);
  const buf = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  ["p", "n", "c"].forEach((n, i) => { const l = gl.getAttribLocation(prog, n); gl.enableVertexAttribArray(l); gl.vertexAttribPointer(l, 3, gl.FLOAT, false, 36, i * 12); });
  const U = (n) => gl.getUniformLocation(prog, n);
  let count = 0, turn = 0, raf = 0, drag = null, spin = 0;

  function build(hour) {
    const v = [], tri = (a, b, c, n, k) => { for (const p of [a, b, c]) v.push(...p, ...n, ...k); };
    const quad = (a, b, c, d, k) => { const u = b.map((x, i) => x - a[i]), w = d.map((x, i) => x - a[i]), n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]]; tri(a, b, c, n, k); tri(a, c, d, n, k); };
    // a prism: an outline in x/z, from y0 to y1
    const prism = (o, y0, y1, k) => { const n = o.length; for (let i = 0; i < n; i++) { const a = o[i], b = o[(i + 1) % n]; quad([a[0], y0, a[1]], [b[0], y0, b[1]], [b[0], y1, b[1]], [a[0], y1, a[1]], k); } for (let i = 1; i < n - 1; i++) tri([o[0][0], y1, o[0][1]], [o[i][0], y1, o[i][1]], [o[i + 1][0], y1, o[i + 1][1]], [0, 1, 0], k); };
    const box = (x, z, w, d, y0, y1, k) => prism([[x, z + d], [x + w, z + d], [x + w, z], [x, z]], y0, y1, k);
    const land = rgb("land"), hull = rgb("solid"), pale = rgb("hull"), edge = rgb("edge"), under = rgb("under"), mag = rgb("mag"), deep = rgb("deep"), paper = rgb("paper");
    const level = (tide(hour) - 3) * 0.32, wc = rgb("shoal").map((x) => -Math.max(0.02, x));
    quad([-80, level, 80], [80, level, 80], [80, level, -80], [-80, level, -80], wc);
    // the shore along the back, and one pier per quay
    box(-60, -40, 120, 24.5, -4, 1.5, land); 
    const names = [...new Set(berths.map((b) => b.quay))], at = {};
    names.forEach((q, i) => { const x = -21 + i * 10.6; box(x - 1.25, -16, 2.5, 25, -4, 1.5, land); berths.filter((b) => b.quay === q).forEach((b, j) => (at[b.n] = { x: x + (j % 2 ? -1 : 1) * 2.75, z: j > 1 ? -12.5 : -2.5 + (j > 1 ? 0 : 0), side: j % 2 ? -1 : 1 })); for (let s = 0; s < 3; s++) box(x - 4 + s * 2.9, -23 - (i % 2) * 2, 2.3, 4, 1.5, 3 + ((i + s) % 3) * 0.7, (i + s) % 2 ? pale : edge); });
    // cranes on the container pier
    const cx = -21 + names.indexOf("Container Terminal") * 10.6; for (const z of [-8, 1]) { for (const dx of [-0.95, 0.75]) box(cx + dx, z, 0.22, 0.22, 1.5, 6.4, mag); box(cx - 4.6, z - 0.05, 9.2, 0.3, 6.4, 6.75, mag); }
    for (const s of ships) {
      if (hour < s.arr || hour > s.arr + s.stay) continue;
      const p = at[berths[s.berth].n], L = s.loa / 17, W = Math.max(0.8, L * 0.17), x = p.x, z = Math.min(p.z + 6, p.z + L / 2), y = level - s.draught * 0.09, top = level + 0.75 + s.loa / 420, k = s.kind === "ferry" ? paper : s.kind === "tank" ? under : hull;
      prism([[x - W, z - L], [x - W, z - L * 0.18], [x, z + L * 0.06], [x + W, z - L * 0.18], [x + W, z - L]].map(([a, b]) => [a, b]), y, top, k);
      box(x - W * 0.75, z - L * 0.96, W * 1.5, L * 0.11, top, top + 1.25, paper); box(x - W * 0.25, z - L * 0.99, W * 0.5, L * 0.04, top + 1.25, top + 1.8, mag);
      const n = Math.floor(L / 1.15) - 2, cols = [deep, pale, under, edge, mag];
      if (s.kind === "box") for (let i = 0; i < n; i++) for (let r = 0; r < 2; r++) box(x - W * 0.85 + r * W * 0.87, z - L * 0.8 + i * 1.02, W * 0.8, 0.94, top, top + 0.42 * (1 + ((i * 3 + r * 2 + s.id) % 3)), cols[(i * 2 + r * 3 + s.id) % 5]);
      else if (s.kind === "ferry") box(x - W * 0.85, z - L * 0.84, W * 1.7, L * 0.6, top, top + 0.7, pale);
      else if (s.kind === "timber") box(x - W * 0.8, z - L * 0.8, W * 1.6, L * 0.52, top, top + 0.55, land);
      else for (let i = 0; i < Math.max(1, n - 1); i++) box(x - W * 0.6, z - L * 0.8 + i * 1.15, W * 1.2, 0.85, top, top + 0.16, edge);
    }
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(v), gl.STATIC_DRAW); count = v.length / 9;
  }
  function draw() {
    const r = devicePixelRatio || 1, w = Math.round(canvas.clientWidth * r), h = Math.round(canvas.clientHeight * r);
    if (!w || !h) return;
    if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
    const sky = rgb("shoal-2"), a = 0.52 - 0.75 * (1 - turn) + spin, R = 45 + 16 * (1 - turn), eye = [Math.sin(a) * R, 21 + 9 * (1 - turn), Math.cos(a) * R];
    gl.viewport(0, 0, w, h); gl.clearColor(...sky, 1); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.uniformMatrix4fv(U("m"), false, camera(eye, [0, 0, -5], w / h)); gl.uniform3fv(U("sky"), sky);
    gl.drawArrays(gl.TRIANGLES, 0, count);
  }
  const set = () => { range.style.setProperty("--p", `${(range.value / range.max) * 100}%`); out.textContent = `${String(Math.floor(range.value)).padStart(2, "0")}:${String(Math.round((range.value % 1) * 60)).padStart(2, "0")}`; build(+range.value); draw(); };
  range.addEventListener("input", set);
  canvas.addEventListener("pointerdown", (e) => { drag = [e.clientX, spin]; try { canvas.setPointerCapture(e.pointerId); } catch {} });
  canvas.addEventListener("pointermove", (e) => { if (drag) { spin = drag[1] - (e.clientX - drag[0]) / 260; draw(); } });
  for (const k of ["pointerup", "pointercancel"]) canvas.addEventListener(k, () => (drag = null));
  document.addEventListener("themechange", set);
  new ResizeObserver(draw).observe(canvas);
  range.value = NOW; set();
  return () => { // swing in
    cancelAnimationFrame(raf); let t0 = null;
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) { turn = 1; return draw(); }
    const f = (t) => { t0 ??= t; const u = Math.min(1, (t - t0) / 1600); turn = 1 - (1 - u) ** 4; draw(); if (u < 1) raf = requestAnimationFrame(f); };
    raf = requestAnimationFrame(f);
  };
}
