// domcast live lab site: a deterministic test site (no randomness, fixed webfonts, fixed
// transitions, a time-locked canvas). Serves every page from templates in this file plus
// site/lab.css and site/lab.js. Fonts and video come from fixed local files.
// usage: node server.mjs [port=8080] [host=0.0.0.0]
import http from "node:http";
import { readFileSync, existsSync, statSync, createReadStream } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
const here = dirname(fileURLToPath(import.meta.url));
const port = +(process.argv[2] || 8080);
const host = process.argv[3] || "0.0.0.0";
const first = (...ps) => ps.find((p) => existsSync(p));
const FONTS = {
  sans: first(`${here}/site/sans.otf`, "/usr/share/fonts/opentype/inter/Inter-Regular.otf"),
  mono: first(`${here}/site/mono.ttf`, "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf"),
};
const VIDEO = first(`${here}/site/clip.mp4`);

const header = `<header><span class="logo">Lab</span><nav class="menu">
  <div class="item"><a id="nav-home" href="/">Home</a></div>
  <div class="item css"><span id="m-products">Products ▾</span><div class="dropdown">
    <a href="#" data-pick id="p-alpha">Alpha</a><a href="#" data-pick id="p-beta">Beta</a><a href="#" data-pick id="p-gamma">Gamma</a></div></div>
  <div class="item js"><span id="m-docs">Docs ▾</span><div class="dropdown">
    <a href="#" data-pick id="d-guide">Guide</a><a href="#" data-pick id="d-api">API</a><a href="#" data-pick id="d-faq">FAQ</a></div></div>
  <div class="item"><a id="nav-list" href="/list">List</a></div>
  <div class="item"><a id="nav-form" href="/form">Form</a></div>
  <div class="item"><a id="nav-media" href="/media">Media</a></div>
  <div class="item"><a id="nav-spa" href="/spa">SPA</a></div>
  <div class="item"><a id="nav-sys" href="/system">System fonts</a></div>
</nav><span id="tick">tick</span></header>`;
const page = (title, body, cls = "") => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>
<meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/lab.css"></head>
<body class="${cls}">${header}<main>${body}</main><script src="/lab.js"></script></body></html>`;

const home = page("Lab home", `<h1>Lab home</h1><p id="picked">picked: none</p>
<div class="row card"><button class="b" id="dec">−</button><span class="count" id="count">0</span><button class="b" id="inc">+</button>
<button class="b" id="toggle">Off</button><button class="b" id="openModal">Open modal</button><button class="b" id="addRow">Add row</button><button id="fadeBtn">Fade</button>
<p class="inl" id="inlP">Read <a href="#welcome" id="inlLink">Welcome to the lab</a>, or <span id="inlSpan">tap here</span>: <span id="inlN">inline 0</span></p></div>
<div class="card tabcard"><div class="slide"><button class="b" id="slideBtn">Slide</button><div id="drawer">Drawer: slid in by a class the page toggles</div></div><div class="tabs"><button aria-selected="true" id="tab0">Overview</button><button aria-selected="false" id="tab1">Details</button><button aria-selected="false" id="tab2">Settings</button></div>
<div class="panel">Overview: the first tab's panel text.</div></div>
<div id="rows" class="row"></div>
<div class="row"><button class="b slow" id="slowBtn">Slow hover</button><button class="b grow" id="growBtn">Grow</button><span id="growN">grow 0</span>
<div class="ovf" id="ovf">Overflowing text in a box that is shorter than its two lines of text, click me</div><span id="ovfN">ovf 0</span></div>
<iframe id="frame" src="/frame" width="520" height="90" style="border:1px solid #99a;background:#fff"></iframe>
<div class="cards">${[1, 2, 3].map((i) => `<div class="lcard" id="card${i}"><a href="#card-${i}" id="cardLink${i}">Card ${i}</a><p>A card whose whole area is its link (a stretched ::after), as many sites do.</p></div>`).join("")}</div><p id="cardN">card none</p>
<h2>Tiles</h2><div class="tiles">${Array.from({ length: 12 }, (_, i) => `<div class="tile" id="tile${i}">Tile ${i + 1}</div>`).join("")}</div>
${Array.from({ length: 8 }, (_, i) => `<p>Paragraph ${i + 1}. The quick brown fox jumps over the lazy dog; pack my box with five dozen liquor jugs.</p>`).join("")}
<div class="modal-bg"><div class="modal"><h2>Modal</h2><p>A modal dialog opened by a button.</p><button class="b" id="closeModal">Close</button></div></div>`);
const hue = (i) => (i * 37) % 360;
const list = page("Lab list", `<h1>Long list</h1><div class="list">${Array.from({ length: 200 }, (_, i) => `<div class="li" id="li${i}"><img loading="lazy" width="96" height="64" src="/img/${i}.svg" alt="img ${i}"><span>Item ${i + 1}: deterministic row with an image that loads lazily.</span></div>`).join("")}</div>`);
const form = page("Lab form", `<h1>Form</h1><form class="f card" onsubmit="return false">
<label for="name">Name</label><input type="text" id="name" name="name" autocomplete="off">
<label for="fruit">Fruit</label><select id="fruit" name="fruit"><option>apple</option><option>banana</option><option>cherry</option></select>
<label><input type="checkbox" id="agree" name="agree"> I agree</label>
<label><input type="radio" id="r1" name="size" value="s"> Small</label><label><input type="radio" id="r2" name="size2" value="l"> Large</label>
<label for="day">Date</label><input type="date" id="day" name="day" value="2026-12-01">
<label for="col">Colour</label><input type="color" id="col" name="col" value="#3366cc">
</form>`);
const media = page("Lab media", `<h1>Media</h1><div class="row"><canvas id="cv" width="480" height="220"></canvas>
${VIDEO ? `<video id="vid" src="/clip.mp4" width="480" muted loop autoplay playsinline></video>` : "<p>(no video file)</p>"}</div>`);
const spa = page("Lab SPA", `<h1>SPA</h1><div class="row"><a data-spa id="r-one" href="/spa/one">One</a><a data-spa id="r-two" href="/spa/two">Two</a><a data-spa id="r-three" href="/spa/three">Three</a></div><div class="card spa-view"></div>`);
const sys = page("Lab system fonts", `<h1>System fonts</h1><h2>Georgia heading</h2>${Array.from({ length: 6 }, (_, i) => `<p>Verdana paragraph ${i + 1}: The quick brown fox jumps over the lazy dog. <code>code()</code></p>`).join("")}<button class="b" id="inc">+</button> <span class="count" id="count">0</span>`, "sys");
// A same-origin frame with hover targets (embeds, widgets and consent dialogs are frames).
const frame = `<!doctype html><html><head><style>body{margin:8px;font:16px sans-serif}
.fb{display:inline-block;padding:10px 16px;margin-right:8px;border:1px solid #3a4466;border-radius:8px;background:#fff}
.fb:hover{background:#ffd27a}</style></head><body><span class="fb" id="fb1">Frame A</span><span class="fb" id="fb2">Frame B</span><span class="fb" id="fb3">Frame C</span>
<span id="fn">frame 0</span><script>let n = 0; document.getElementById("fb2").onclick = () => { n++; document.getElementById("fn").textContent = "frame " + n; parent.__frameClicks = n; };</script></body></html>`;
const PAGES = { "/": home, "/list": list, "/form": form, "/media": media, "/spa": spa, "/spa/one": spa, "/spa/two": spa, "/spa/three": spa, "/system": sys, "/frame": frame };

http.createServer((req, res) => {
  const u = new URL(req.url, "http://x");
  const p = u.pathname;
  const send = (code, type, body, cache = "no-store") => { res.writeHead(code, { "content-type": type, "cache-control": cache }); res.end(body); };
  if (PAGES[p]) return send(200, "text/html; charset=utf-8", PAGES[p]);
  if (p === "/lab.css") return send(200, "text/css", readFileSync(`${here}/site/lab.css`), "max-age=3600");
  if (p === "/lab.js") return send(200, "text/javascript", readFileSync(`${here}/site/lab.js`), "max-age=3600");
  if (p.startsWith("/font/") && FONTS[p.slice(6)]) return send(200, p.endsWith("sans") ? "font/otf" : "font/ttf", readFileSync(FONTS[p.slice(6)]), "max-age=3600");
  const m = p.match(/^\/img\/(\d+)\.svg$/);
  if (m) { const i = +m[1]; return send(200, "image/svg+xml", `<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><rect width="96" height="64" fill="hsl(${hue(i)},60%,70%)"/><text x="48" y="40" font-size="20" text-anchor="middle" font-family="sans-serif">${i}</text></svg>`, "max-age=3600"); }
  if (p === "/clip.mp4" && VIDEO) {
    const size = statSync(VIDEO).size;
    const r = /bytes=(\d*)-(\d*)/.exec(req.headers.range || "");
    if (r) { const a = r[1] ? +r[1] : 0; const b = r[2] ? +r[2] : size - 1; res.writeHead(206, { "content-type": "video/mp4", "accept-ranges": "bytes", "content-range": `bytes ${a}-${b}/${size}`, "content-length": b - a + 1 }); return createReadStream(VIDEO, { start: a, end: b }).pipe(res); }
    res.writeHead(200, { "content-type": "video/mp4", "accept-ranges": "bytes", "content-length": size }); return createReadStream(VIDEO).pipe(res);
  }
  send(404, "text/plain", "not found");
}).listen(port, host, () => console.log(`lab site on http://${host}:${port}/`));
