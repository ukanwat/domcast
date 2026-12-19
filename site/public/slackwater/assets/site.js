import { fit, tone } from "/domcast/slackwater/assets/tide.js";
import { icon } from "/domcast/slackwater/assets/icons.js";
const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];

// menus
for (const m of $$(".has-menu")) {
  const b = $("button", m), menu = $(".menu", m);
  const set = (on) => { b.setAttribute("aria-expanded", on); menu.classList.toggle("open", on); };
  b.addEventListener("click", () => set(b.getAttribute("aria-expanded") !== "true"));
  menu.addEventListener("click", () => set(false));
  document.addEventListener("pointerdown", (e) => { if (!m.contains(e.target)) set(false); });
  m.addEventListener("keydown", (e) => { if (e.key === "Escape") { set(false); b.focus(); } });
}
// the nav: condenses on scroll, a plate follows the pointer, the Product panel previews its links
const nav = $(".nav");
if (nav) {
  const set = () => nav.classList.toggle("down", scrollY > 24);
  addEventListener("scroll", set, { passive: true }); set();
  const plate = $(".plate", nav), bar = $("nav", nav), to = (e) => { plate.style.width = `${e.offsetWidth}px`; plate.style.transform = `translateX(${e.getBoundingClientRect().left - bar.getBoundingClientRect().left}px)`; plate.classList.add("on"); requestAnimationFrame(() => plate.classList.add("set")); };
  const home = $("[aria-current]", bar), rest = () => (home ? to(home) : plate.classList.remove("on", "set"));
  for (const e of $$("[data-nav]", nav)) { e.addEventListener("pointerenter", () => to(e)); e.addEventListener("focus", () => to(e)); }
  bar.addEventListener("pointerleave", rest);
  document.fonts.ready.then(rest);
  for (const a of $$("[data-peek]", nav)) for (const ev of ["pointerenter", "focus"]) a.addEventListener(ev, () => $$(".peek svg", nav).forEach((s, i) => s.classList.toggle("on", i === +a.dataset.peek)));
  const burger = $("[data-burger]", nav), drop = $(".drop", nav), open = (on) => { burger.setAttribute("aria-expanded", on); drop.classList.toggle("open", on); };
  burger.addEventListener("click", () => open(!drop.classList.contains("open")));
  drop.addEventListener("click", () => open(false));
}
// sections ease in once, the first time they are seen
const seen = new IntersectionObserver((es) => { for (const e of es) if (e.isIntersecting) { e.target.classList.add("seen"); seen.unobserve(e.target); } }, { rootMargin: "0px 0px -8% 0px" });
if (!matchMedia("(prefers-reduced-motion: reduce)").matches) for (const e of $$("[data-rise]")) { e.classList.add("up-in"); seen.observe(e); }
// segmented controls: the plate slides under the chosen one
for (const s of $$(".seg")) {
  const plate = $("i", s), bs = $$("button", s), attr = s.getAttribute("role") === "tablist" ? "aria-selected" : "aria-pressed";
  const move = () => { const on = bs.find((b) => b.getAttribute(attr) === "true"); plate.style.width = `${on.offsetWidth}px`; plate.style.transform = `translateX(${on.offsetLeft}px)`; };
  for (const b of bs) b.addEventListener("click", () => { bs.forEach((o) => o.setAttribute(attr, o === b)); move(); s.dispatchEvent(new CustomEvent("pick", { detail: b.dataset.v })); });
  document.fonts.ready.then(() => { move(); plate.offsetWidth; plate.classList.add("set"); });
  new ResizeObserver(move).observe(s); // a closed dialog has no size yet
}
const track = (r) => r.style.setProperty("--p", `${((r.value - r.min) / (r.max - r.min)) * 100}%`);
for (const r of $$("input[type=range]")) { track(r); r.addEventListener("input", () => track(r)); }
for (const b of $$("[data-copy]")) b.addEventListener("click", async () => {
  const pre = $("pre", b.closest(".code"));
  try { await navigator.clipboard.writeText(pre.textContent); } catch { getSelection().selectAllChildren(pre); }
  b.textContent = "Copied";
  setTimeout(() => (b.textContent = "Copy"), 1600);
});

// light and dark
const root = document.documentElement, flip = $("[data-theme-flip]"), seg = $("[data-theme-seg]");
const isDark = () => getComputedStyle(root).colorScheme === "dark";
const face = () => { if (flip) flip.innerHTML = `${icon(isDark() ? "sun" : "moon", 15)}<span>${isDark() ? "Light" : "Dark"}</span>`; };
function setTheme(v) {
  if (v === "light") delete root.dataset.theme; else root.dataset.theme = v;
  if (!window.slackwater) try { 0; } catch {} // a session leaves nothing behind
  face(); document.dispatchEvent(new Event("themechange"));
}
flip?.addEventListener("click", () => setTheme(isDark() ? "light" : "dark"));
seg?.addEventListener("pick", (e) => setTheme(e.detail));
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => { face(); document.dispatchEvent(new Event("themechange")); });
face();
if (root.dataset.theme && seg) $(`[data-v=${root.dataset.theme}]`, seg).click();

const ap = $("[data-app]");
if (ap) import("/domcast/slackwater/assets/app.js").then((m) => m.mountApp(ap));

const sea = $(".sea");
if (sea) import("/domcast/slackwater/assets/sea.js").then((m) => m.mountSea(sea, $("#draught"), $("#hour"), track));

// pricing
const quay = $(".quay");
if (quay) {
  const stops = [2, 4, 8, 12, 20, 40, 80], r = $("input", quay), fleet = $(".fleet", quay);
  let yearly = true;
  const eur = (n) => `€${String(n).replace(/\B(?=(\d{3})+$)/g, ",")}`;
  const show = () => {
    const n = stops[r.value], H = yearly ? +quay.dataset.harbour : +quay.dataset.harbour + 8, P = yearly ? 26 : 32;
    $("#berth-n").textContent = `${n} berths`;
    [...fleet.children].forEach((e, i) => e.classList.toggle("on", i < n));
    const plan = n <= 4 ? "creek" : n <= 20 ? "harbour" : "port";
    for (const c of $$(".plan-c")) c.classList.toggle("fit", c.dataset.plan === plan);
    $('[data-plan=harbour] .amt').textContent = eur(H * Math.min(n, 20)); $('[data-plan=harbour] .per').textContent = `a month, €${H} a berth${n > 20 ? ", up to 20" : ""}`;
    $('[data-plan=port] .amt').textContent = eur(P * Math.max(n, 20)); $('[data-plan=port] .per').textContent = `a month, €${P} a berth${n < 20 ? ", from 20" : ""}`;
  };
  r.addEventListener("input", show);
  $(".seg").addEventListener("pick", (e) => { yearly = e.detail === "year"; show(); });
  show();
}

// sign-up: the pass fills in as you type
const pass = $(".pass");
if (pass) {
  for (const k of ["name", "email", "harbour"]) {
    const i = $(`#${k}`), o = $(`[data-pass=${k}]`), empty = o.textContent;
    i.addEventListener("input", () => { o.textContent = i.value || empty; o.classList.toggle("empty", !i.value); });
  }
  const c = $(".join-r canvas"), draw = () => {
    const { g, w, h } = fit(c); // depth contours
    g.lineWidth = 1;
    for (let i = 0; i < 11; i++) {
      g.beginPath();
      for (let x = 0; x <= w; x += 6) { const y = h * (.1 + i * .085) + Math.sin(x / 130 + i * .55) * (30 - i * 1.2) + Math.sin(x / 57 + i) * 7; x ? g.lineTo(x, y) : g.moveTo(x, y); }
      g.strokeStyle = tone(i % 4 === 1 ? "water" : "shoal"); g.stroke();
    }
  };
  new ResizeObserver(draw).observe(c); draw(); document.addEventListener("themechange", draw);
}
// sign-up: account, quay, then the harbour is made
const join = $("[data-join]");
if (join) {
  const step = (n) => { for (const e of $$("[data-step]", join)) e.hidden = +e.dataset.step !== n; $$(".steps i", join).forEach((e, i) => e.classList.toggle("on", i < n)); $(`[data-step="${n}"] input`, join)?.focus(); };
  const good = (id, ok) => { const i = $(`#${id}`), f = i.closest(".field"), v = ok(i.value.trim()); f.classList.toggle("bad", !v); if (!v) i.focus(); return v; };
  for (const i of $$("input", join)) i.addEventListener("input", () => i.closest(".field").classList.remove("bad"));
  let n = 4;
  const count = (d) => { n = Math.max(1, Math.min(80, n + d)); $("[data-berths]").textContent = n; };
  $("[data-less]").addEventListener("click", () => count(-1)); $("[data-more]").addEventListener("click", () => count(1));
  $("[data-sso]").addEventListener("click", () => good("email", (v) => /^\S+@\S+\.\S+$/.test(v)));
  join.addEventListener("submit", (e) => {
    e.preventDefault();
    if (!$('[data-step="1"]').hidden) { const b = good("name", (v) => v), a = good("email", (v) => /^\S+@\S+\.\S+$/.test(v)); if (a && b) step(2); return; }
    if ($('[data-step="2"]').hidden || !good("harbour", (v) => v)) return;
    step(3);
    const ls = $$(".making li"), go = (i) => { if (i) ls[i - 1].className = "ok"; if (ls[i]) { ls[i].className = "go"; setTimeout(go, 750, i + 1); } else { $("[data-made]").textContent = `${$("#harbour").value.trim()} is open.`; $("[data-enter]").hidden = false; } };
    go(0);
  });
}
for (const f of $$("form[data-done]")) f.addEventListener("submit", (e) => { e.preventDefault(); f.hidden = true; f.nextElementSibling.hidden = false; });
