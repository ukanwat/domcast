// domcast live lab page logic. Deterministic: no randomness; the canvas is time-locked to the
// wall clock so two browsers show the same frame at the same moment.
(() => {
  const S = { counter: 0, toggle: false, modal: false, tab: 0, jsMenu: false, clicks: 0, menuPicks: 0 };
  const log = (window.__labLog = []);
  const note = (ev, id) => { log.push({ t: Date.now(), ev, id }); if (log.length > 400) log.shift(); };
  const $ = (s) => document.querySelector(s);
  const on = (sel, ev, fn) => { const e = $(sel); if (e) e.addEventListener(ev, fn); };

  // JS-driven hover menu (mouseenter/mouseleave, as many sites do).
  const jm = $(".item.js");
  if (jm) {
    jm.addEventListener("mouseenter", () => { S.jsMenu = true; jm.classList.add("open"); note("jsmenu-open"); });
    jm.addEventListener("mouseleave", () => { S.jsMenu = false; jm.classList.remove("open"); note("jsmenu-close"); });
  }
  for (const a of document.querySelectorAll(".dropdown a[data-pick]")) a.addEventListener("click", (e) => { e.preventDefault(); S.menuPicks++; $("#picked").textContent = "picked: " + a.textContent; note("pick", a.textContent); });

  on("#inc", "click", () => { S.counter++; $("#count").textContent = String(S.counter); note("inc"); });
  on("#dec", "click", () => { S.counter--; $("#count").textContent = String(S.counter); note("dec"); });
  on("#toggle", "click", () => { S.toggle = !S.toggle; $("#toggle").classList.toggle("on", S.toggle); $("#toggle").textContent = S.toggle ? "On" : "Off"; note("toggle"); });
  on("#openModal", "click", () => { S.modal = true; $(".modal-bg").classList.add("open"); note("modal-open"); });
  on("#closeModal", "click", () => { S.modal = false; $(".modal-bg").classList.remove("open"); note("modal-close"); });
  for (const [i, b] of [...document.querySelectorAll(".tabs button")].entries())
    b.addEventListener("click", () => {
      S.tab = i;
      for (const [j, x] of [...document.querySelectorAll(".tabs button")].entries()) x.setAttribute("aria-selected", String(i === j));
      $(".panel").textContent = ["Overview: the first tab's panel text.", "Details: a second panel, longer, with more words in it to wrap.", "Settings: the third panel."][i];
      note("tab", i);
    });
  // Item list: each click adds a row (DOM insertions).
  on("#addRow", "click", () => { const li = document.createElement("div"); li.className = "card"; li.textContent = "Row " + (document.querySelectorAll("#rows .card").length + 1); $("#rows").append(li); note("add"); });
  addEventListener("click", () => { S.clicks++; }, true);
  addEventListener("pointerdown", (e) => note("pointerdown", e.target && e.target.id), true);
  addEventListener("click", (e) => note("click", e.target && e.target.id), true);
  addEventListener("keydown", (e) => note("keydown", e.key), true);

  // Real-site patterns: a time-locked ticker (the page mutates continuously, as real pages do),
  // a stretched card link, overflowing text, a button that grows on hover.
  S.grow = 0; S.ovf = 0; S.card = null; S.inl = 0; S.drawer = false;
  const tick = $("#tick");
  if (tick) setInterval(() => { tick.textContent = "t" + (Math.floor(Date.now() / 200) % 1000); }, 50);
  on("#growBtn", "click", () => { S.grow++; $("#growN").textContent = "grow " + S.grow; note("grow"); });
  on("#ovf", "click", () => { S.ovf++; $("#ovfN").textContent = "ovf " + S.ovf; note("ovf"); });
  // A click toggles a class that slides a panel in (a CSS transition the page's change starts).
  on("#slideBtn", "click", () => { S.drawer = !S.drawer; $("#drawer").classList.toggle("in", S.drawer); note("drawer", S.drawer); });
  // Inline elements in running text (a link, a span with a handler): no client box of their own.
  for (const s of ["#inlLink", "#inlSpan"]) on(s, "click", (e) => { e.preventDefault(); S.inl++; $("#inlN").textContent = "inline " + S.inl; note("inl", s); });
  for (const a of document.querySelectorAll(".lcard a")) a.addEventListener("click", (e) => { e.preventDefault(); S.card = a.id; $("#cardN").textContent = "card " + a.id; note("card", a.id); });

  // SPA routing (history API).
  const views = { "/spa/one": "View one: rendered by the router.", "/spa/two": "View two: a different view with a list.<ul><li>alpha</li><li>beta</li><li>gamma</li></ul>", "/spa/three": "View three." };
  const render = () => { const v = $(".spa-view"); if (v) v.innerHTML = views[location.pathname] || "Home view: pick a route."; };
  for (const a of document.querySelectorAll("a[data-spa]"))
    a.addEventListener("click", (e) => { e.preventDefault(); history.pushState(null, "", a.getAttribute("href")); render(); note("route", a.getAttribute("href")); });
  addEventListener("popstate", () => { render(); note("popstate"); });
  if (location.pathname.startsWith("/spa")) render();

  // Canvas: time-locked animation (frame = wall clock).
  const cv = $("#cv");
  if (cv) {
    const g = cv.getContext("2d");
    const draw = () => {
      const t = Date.now() % 4000 / 4000;
      g.fillStyle = "#20263a"; g.fillRect(0, 0, cv.width, cv.height);
      for (let i = 0; i < 6; i++) { g.fillStyle = `hsl(${i * 60},70%,60%)`; g.beginPath(); g.arc(30 + ((t + i / 6) % 1) * (cv.width - 60), 40 + i * 30, 12, 0, 7); g.fill(); }
      requestAnimationFrame(draw);
    };
    draw();
  }

  window.__lab = () => {
    const f = document.querySelector("form.f");
    const form = f ? Object.fromEntries([...f.elements].filter((e) => e.name).map((e) => [e.name, e.type === "checkbox" || e.type === "radio" ? e.checked : e.value])) : null;
    let a = document.activeElement;
    return { path: location.pathname, ...S, frameClicks: window.__frameClicks || 0, rows: document.querySelectorAll("#rows .card").length, form, sy: Math.round(scrollY), active: a && a !== document.body ? a.localName + (a.id ? "#" + a.id : a.name ? "[" + a.name + "]" : "") : null, picked: $("#picked") ? $("#picked").textContent : null };
  };
})();
