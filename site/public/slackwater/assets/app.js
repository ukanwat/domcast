// The Slackwater app: the berth board, arrivals, tides and inbox over one harbour's day.
import { NOW, KEEP, CHANNEL, berths, quays, ships, kinds, messages, tide, clearance, clock, windows, trouble, settle, phase } from "/domcast/slackwater/assets/harbour.js";
import { drawTide } from "/domcast/slackwater/assets/tide.js";
import { icon } from "/domcast/slackwater/assets/icons.js";
import { mountModel } from "/domcast/slackwater/assets/model.js";
import "/domcast/slackwater/assets/gauge.js";

export function mountApp(root) {
  const $ = (s) => root.querySelector(s), $$ = (s) => [...root.querySelectorAll(s)];
  const lanes = $(".lanes"), curve = $(".tide svg"), now = $(".now"), insp = $(".insp"), status = $(".status"), toastEl = $(".toast");
  let sel = ships.find((s) => s.name === "Halcyon Reach"), at = null, running = 0, view = "board", kind = "", quay = "", need = sel.draught + KEEP - CHANNEL;
  const pc = (t) => `${(t / 24) * 100}%`, end = (s) => s.arr + s.stay, day = (t) => (t >= 24 ? " Wed" : "");

  // ---- the board ----
  for (let t = 2; t < 24; t += 2) $(".hours").insertAdjacentHTML("beforeend", `<span${t % 4 ? ' class="odd"' : ""} style="left:${pc(t)}">${clock(t)}</span>`);
  $(".berths").innerHTML = berths.map((b) => `<div class="berth${b.last ? " gap" : ""}"><b>${b.n}</b><span>${b.len} m</span><span>${b.depth.toFixed(1)}</span></div>`).join("");
  lanes.innerHTML = `${berths.map((b) => `<div class="lane${b.last ? " gap" : ""}"></div>`).join("")}<div class="win"></div><div class="win"></div>`;
  const laneEls = $$(".lane"), berthEls = $$(".berth"), wins = $$(".win");
  const make = (s) => {
    const b = document.createElement("button");
    Object.assign(b, { type: "button", className: "ship", innerHTML: `${icon(kinds[s.kind][1], 14)}<span>${s.name}</span>` });
    b.dataset.ship = s.name; b.style.width = pc(s.stay);
    lanes.append(b);
    return b;
  };
  const els = ships.map(make);
  $(".head").style.left = `calc(var(--quay) + (100% - var(--quay)) * ${NOW / 24})`;
  const rh = () => laneEls.find((e) => !e.classList.contains("off")).offsetHeight || 36;
  const shown = () => berths.map((_, i) => i).filter((i) => !quay || berths[i].quay === quay);

  function place(h = parseFloat(getComputedStyle(root).getPropertyValue("--rh"))) {
    const order = shown();
    ships.forEach((s, i) => {
      const k = order.indexOf(s.berth), e = els[i];
      e.style.left = pc(s.arr);
      e.classList.toggle("tight", (s.stay / 24) * lanes.clientWidth < 112);
      if (k >= 0) e.style.top = `${k * h + 4}px`;
      e.classList.toggle("gone", k < 0);
      e.classList.toggle("dim", !!kind && s.kind !== kind);
    });
  }
  function paint() {
    const bad = ships.filter(trouble);
    ships.forEach((s, i) => {
      const c = els[i].classList, t = at ?? NOW;
      c.toggle("bad", bad.includes(s)); c.toggle("sel", s === sel);
      c.toggle("here", t >= s.arr && t <= end(s)); c.toggle("past", t > end(s));
    });
    status.className = `status${bad.length ? "" : " ok"}`;
    $("#clashes").innerHTML = bad.length ? bad.map((s) => `<button type="button" data-show="${s.id}"><b>${s.name}</b><span>${trouble(s)}</span></button>`).join("") : "<p>Every ship has water and a berth.</p>";
    status.innerHTML = `${icon(bad.length ? "triangle-alert" : "circle-check", 15)}${bad.length ? `${bad.length} ${bad.length > 1 ? "clashes" : "clash"}` : "No clashes"}`;
    $("[data-settle]").disabled = !bad.length;
    const w = windows((sel || ships[0]).draught);
    wins.forEach((e, i) => { e.style.opacity = sel && w[i] ? "" : 0; if (w[i]) { e.style.left = pc(w[i][0]); e.style.width = pc(w[i][1] - w[i][0]); } });
    $("[data-count=arrivals]").textContent = ships.filter((s) => s.arr > NOW).length;
    $("[data-count=inbox]").textContent = messages.filter((m) => m.unread).length || "";
    inspect(); quayList();
    if (view === "arrivals") arrivals();
  }
  function quayList() {
    $(".ap-quays").innerHTML = quays.map(([q, bs]) => {
      const n = bs.filter(([b]) => ships.some((s) => berths[s.berth].n === b && NOW >= s.arr && NOW <= end(s))).length;
      return `<button type="button" data-quay="${q}"${q === quay ? ' aria-pressed="true"' : ""}>${q}<span class="occ" title="${n} of ${bs.length} berths taken">${bs.map((_, i) => `<i${i < n ? ' class="on"' : ""}></i>`).join("")}</span></button>`;
    }).join("");
  }
  // The selected ship: its water, and its call from pilot to last line.
  function inspect() {
    $("[data-view=board]").classList.toggle("solo", !sel);
    if (!sel) return;
    const s = sel, t = trouble(s), c = clearance(s.arr, s.draught), a = Math.max(0, s.arr - 5), z = a + 24, X = (h) => ((h - a) / (z - a)) * 240, Y = (h) => 60 - (h / 5.4) * 52;
    const line = (p, q) => { let d = ""; for (let h = p; h <= q + 0.01; h += 0.25) d += `${d ? "L" : "M"}${X(h).toFixed(1)} ${Y(tide(h)).toFixed(1)}`; return d; };
    const lvl = s.draught + KEEP - CHANNEL, dot = (h) => `<circle cx="${X(h).toFixed(1)}" cy="${Y(tide(h)).toFixed(1)}" r="3.5" class="${clearance(h, s.draught) < KEEP ? "no" : "ok"}"/>`;
    const steps = [["Pilot boards", s.arr - 0.75], ["First line ashore", s.arr], [s.kind === "ferry" ? "Ramp down" : "Cargo starts", s.arr + 0.5], [s.kind === "ferry" ? "Ramp up" : "Cargo done", end(s) - 0.75], ["Last line off", end(s)]];
    insp.innerHTML = `<header><div><h3>${s.name}</h3><p>${kinds[s.kind][0]}, ${s.loa} m <span class="num">${s.call}</span></p></div><button type="button" class="x" data-deselect aria-label="Close">${icon("x")}</button></header>
${t ? `<p class="say">${t}</p>` : ""}
<dl><div><dt>Berth</dt><dd>${berths[s.berth].n}, ${berths[s.berth].quay}</dd></div><div><dt>From</dt><dd>${s.from}</dd></div><div><dt>Next port</dt><dd>${s.to}</dd></div><div><dt>Draught</dt><dd>${s.draught.toFixed(1)} m</dd></div><div><dt>Under the keel</dt><dd${c < KEEP ? ' class="low"' : ""}>${c < 0 ? `${(-c).toFixed(1)} m short` : `${c.toFixed(1)} m`}</dd></div></dl>
<svg class="mini" viewBox="0 0 240 60" aria-hidden="true"><path class="w" d="${line(a, z)}L240 60L0 60Z"/><path class="n" d="M0 ${Y(lvl).toFixed(1)}H240"/><path class="c" d="${line(a, z)}"/><path class="s" d="M${X(s.arr).toFixed(1)} 57H${X(end(s)).toFixed(1)}"/>${dot(s.arr)}${dot(end(s))}</svg>
<ol>${steps.map(([l, h]) => `<li${h <= NOW ? ' class="done"' : ""}><span>${l}</span><time>${clock(h)}${day(h)}</time></li>`).join("")}</ol>
<footer><button class="btn sec sm" type="button" data-toast="Message sent to ${s.agent.replace("&", "&amp;")}">${icon("message-square", 15)}${s.agent.replace("&", "&amp;")}</button></footer>`;
  }
  const draw = () => drawTide(curve, { need: sel ? need : null, at });
  let glide = 0;
  function pick(s) {
    sel = s;
    cancelAnimationFrame(glide);
    if (s) {
      const a = need, b = s.draught + KEEP - CHANNEL; let t0 = null;
      const f = (t) => { t0 ??= t; const u = Math.min(1, (t - t0) / 320); need = a + (b - a) * (1 - (1 - u) ** 3); draw(); if (u < 1) glide = requestAnimationFrame(f); };
      glide = requestAnimationFrame(f);
    } else draw();
    paint();
  }
  function hour(t) {
    at = t;
    now.classList.toggle("on", t !== null);
    if (t !== null) now.style.left = `calc(var(--quay) + (100% - var(--quay)) * ${t / 24})`;
    $("[data-level]").textContent = `${tide(t ?? NOW).toFixed(1)} m at ${clock(t ?? NOW)}`;
    draw();
  }
  // Drag a ship to another hour or berth, in quarter hours. Escape and Undo put it back.
  function grab(e, s) {
    e.addEventListener("click", () => sel !== s && pick(s));
    e.addEventListener("pointerdown", (d) => {
      if (d.button) return;
      if (sel !== s) pick(s);
      const x0 = d.clientX, y0 = d.clientY, was = { arr: s.arr, berth: s.berth }, order = shown(), k0 = order.indexOf(s.berth), W = lanes.clientWidth, H = rh();
      try { e.setPointerCapture(d.pointerId); } catch {} // a replayed session has no such pointer
      const move = (m) => {
        const dx = m.clientX - x0, dy = m.clientY - y0;
        if (!e.classList.contains("drag") && Math.hypot(dx, dy) < 4) return;
        e.classList.add("drag");
        const arr = Math.max(0, Math.min(23, Math.round((was.arr + (dx / W) * 24) * 4) / 4)), berth = order[Math.max(0, Math.min(order.length - 1, Math.round(k0 + dy / H)))];
        if (arr !== s.arr || berth !== s.berth) { s.arr = arr; s.berth = berth; place(); paint(); }
      };
      const up = () => {
        e.classList.remove("drag"); e.removeEventListener("pointermove", move);
        if (s.arr !== was.arr || s.berth !== was.berth) toast(`${s.name} moved to ${berths[s.berth].n} at ${clock(s.arr)}`, () => { Object.assign(s, was); place(); paint(); });
      };
      e.addEventListener("pointermove", move);
      e.addEventListener("pointerup", up, { once: true });
      e.addEventListener("pointercancel", up, { once: true });
    });
    e.addEventListener("keydown", (k) => {
      const d = { ArrowLeft: [-0.25, 0], ArrowRight: [0.25, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[k.key];
      if (!d) return;
      k.preventDefault();
      s.arr = Math.max(0, Math.min(23, s.arr + d[0])); s.berth = Math.max(0, Math.min(berths.length - 1, s.berth + d[1]));
      place(); pick(s);
    });
  }
  els.forEach((e, i) => grab(e, ships[i]));

  let toastT = 0;
  function toast(text, undo) {
    clearTimeout(toastT);
    toastEl.innerHTML = `${icon("check", 15)}<span>${text}</span>${undo ? '<button type="button">Undo</button>' : ""}`;
    toastEl.classList.add("on");
    toastEl.querySelector("button")?.addEventListener("click", () => { undo(); toastEl.classList.remove("on"); });
    toastT = setTimeout(() => toastEl.classList.remove("on"), 4200);
  }
  function settleAll() {
    const was = ships.map((s) => [s.berth, s.arr]), queue = ships.filter(trouble).sort((a, b) => b.draught - a.draught);
    if (!queue.length) return;
    const b = $("[data-settle]"), label = b.querySelector("span");
    b.classList.add("busy"); label.textContent = "Settling";
    setTimeout(() => {
      b.classList.remove("busy"); label.textContent = "Settle clashes";
      queue.forEach(settle);
      place(); pick(queue[0]);
      toast(`${queue.map((s) => s.name).join(" and ")} moved`, () => { ships.forEach((s, i) => ([s.berth, s.arr] = was[i])); place(); paint(); });
    }, 520);
  }
  // Run the day: 24 hours in six seconds.
  const runB = $("[data-run]");
  function run() {
    if (running) return stop();
    go("board");
    runB.innerHTML = `${icon("square", 13)}<span>Stop</span>`;
    let t0 = null, last = "";
    const f = (t) => {
      t0 ??= t;
      const h = ((t - t0) / 6000) * 24;
      if (h >= 24) return stop();
      hour(h);
      const key = ships.map((s) => (h > end(s) ? 2 : +(h >= s.arr))).join("");
      if (key !== last) { last = key; ships.forEach((s, i) => { els[i].classList.toggle("here", key[i] === "1"); els[i].classList.toggle("past", key[i] === "2"); }); }
      running = requestAnimationFrame(f);
    };
    running = requestAnimationFrame(f);
  }
  function stop() { cancelAnimationFrame(running); running = 0; runB.innerHTML = `${icon("play", 14)}<span>Run the day</span>`; hour(null); paint(); }
  const strip = $(".tide");
  strip.addEventListener("pointermove", (e) => { if (!running) { const r = strip.getBoundingClientRect(); hour(Math.max(0, Math.min(24, ((e.clientX - r.left) / r.width) * 24))); } });
  strip.addEventListener("pointerleave", () => { if (!running) hour(null); });

  // ---- arrivals ----
  let sort = "arr", up = 1, tab = "all";
  function arrivals() {
    const col = { name: (s) => s.name, berth: (s) => s.berth, arr: (s) => s.arr, end, draught: (s) => s.draught, water: (s) => clearance(s.arr, s.draught) };
    const tabs = [["all", "All", () => true], ["due", "Due", (s) => s.arr > NOW], ["here", "Alongside", (s) => phase(s) === "Alongside"], ["gone", "Sailed", (s) => phase(s) === "Sailed"]];
    const rows = ships.filter(tabs.find((t) => t[0] === tab)[2]).sort((a, b) => (col[sort](a) > col[sort](b) ? 1 : -1) * up);
    const th = (k, l) => `<th${k ? ` data-sort="${k}"${k === sort ? ` aria-sort="${up > 0 ? "ascending" : "descending"}"` : ""}` : ""}>${l}${k === sort ? icon("chevron-down", 13) : ""}</th>`;
    $("[data-view=arrivals]").innerHTML = `<div class="tabs">${tabs.map(([k, l, f]) => `<button type="button" data-tab="${k}"${k === tab ? ' aria-current="true"' : ""}>${l}<span>${ships.filter(f).length}</span></button>`).join("")}</div>
<div class="scroll"><table><thead><tr>${th("name", "Ship")}${th("", "From")}${th("berth", "Berth")}${th("arr", "Arrives")}${th("end", "Leaves")}${th("draught", "Draught")}${th("water", "Water on arrival")}${th("", "Status")}</tr></thead><tbody>${rows.map((s) => {
      const p = phase(s), c = clearance(s.arr, s.draught);
      return `<tr data-row="${s.id}" tabindex="0"><td>${icon(kinds[s.kind][1])}<b>${s.name}</b></td><td>${s.from}</td><td>${berths[s.berth].n}</td><td>${clock(s.arr)}</td><td>${clock(end(s))}${day(end(s))}</td><td>${s.draught.toFixed(1)} m</td><td><i class="gauge${c < KEEP ? " low" : ""}"><i style="width:${Math.max(3, Math.min(100, (c / 6) * 100)).toFixed(0)}%"></i></i>${c < 0 ? "none" : `${c.toFixed(1)} m`}</td><td><span class="st ${p.toLowerCase()}">${p}</span></td></tr>`;
    }).join("")}</tbody></table></div>`;
  }
  // ---- tides: three days, highs and lows ----
  let reveal = 0;
  function tides() {
    const v = $("[data-view=tides]"), turns = [];
    for (let t = 0.1; t < 72; t += 0.05) if ((tide(t) - tide(t - 0.05)) * (tide(t + 0.05) - tide(t)) <= 0) { turns.push(t); t += 1; }
    const days = ["Tue 14", "Wed 15", "Thu 16"], row = (t) => `<div class="${tide(t) > 3 ? "hi" : ""}"><span>${tide(t) > 3 ? "High" : "Low"}</span><b>${clock(t - 0.01)}</b><span>${tide(t).toFixed(1)} m</span></div>`;
    v.innerHTML = `<div class="t-top"><div><b>${tide(NOW).toFixed(1)} m</b><span>${tide(NOW + 0.1) < tide(NOW) ? "Falling" : "Rising"} at ${clock(NOW)}</span></div><div><b>${clock(turns.find((t) => t > NOW) - 0.01)}</b><span>Next slack water</span></div><div><b>${(CHANNEL + tide(NOW)).toFixed(1)} m</b><span>In the channel now</span></div></div>
<div class="t-days">${days.map((d) => `<span>${d}</span>`).join("")}</div><div class="t-chart"><svg class="curve-l" role="img" aria-label="Tide height over three days"></svg></div><div class="t-list">${days.map((_, i) => `<div>${turns.filter((t) => t >= i * 24 && t < i * 24 + 24).map(row).join("")}</div>`).join("")}</div>`;
    const c = v.querySelector(".t-chart svg"), paintAt = (u) => drawTide(c, { from: 0, to: 72, reveal: u, at: u === 1 ? NOW : null });
    cancelAnimationFrame(reveal);
    let t0 = null;
    const f = (t) => { t0 ??= t; const u = Math.min(1, (t - t0) / 900); paintAt(1 - (1 - u) ** 3); if (u < 1) reveal = requestAnimationFrame(f); };
    reveal = requestAnimationFrame(f);
  }
  // ---- inbox ----
  let open = messages[0];
  const esc = (t) => t.replace(/&/g, "&amp;");
  function inbox() {
    const s = ships.find((x) => x.name === open.ship);
    $("[data-view=inbox]").innerHTML = `<div class="mail">${messages.map((m, i) => `<button type="button" data-mail="${i}"${m === open ? ' aria-current="true"' : ""}><span><b${m.unread ? ' class="new"' : ""}>${esc(m.from)}</b><time>${clock(m.at)}</time></span><em>${m.title}</em><p>${m.body[0]}</p></button>`).join("")}</div>
<article><h3>${open.title}</h3><p class="who">${open.who}, ${esc(open.from)}<time>${clock(open.at)}</time></p>${open.body.map((p) => `<p>${p}</p>`).join("")}
<button class="card" type="button" data-show="${s.id}">${icon(kinds[s.kind][1], 18)}<span><b>${s.name}</b><em>${berths[s.berth].n}, ${clock(s.arr)} to ${clock(end(s))}${day(end(s))}</em></span><span class="st ${phase(s).toLowerCase()}">${phase(s)}</span></button>
${(open.sent || []).map((p) => `<p class="mine">${p}</p>`).join("")}<form><input type="text" placeholder="Reply to ${open.who}" aria-label="Reply" autocomplete="off" spellcheck="false"><button class="btn pri sm" type="submit">Send</button></form></article>`;
  }

  // ---- harbour: the model, the camera, the staff and the chart ----
  const hb = $("[data-view=harbour]"), video = hb.querySelector("video"), chart = hb.querySelector(".chart"), gauge = hb.querySelector("tide-gauge");
  let swing = null;
  function harbour() {
    if (!swing) {
      const range = hb.querySelector(".hb-hour input");
      swing = mountModel(hb.querySelector("canvas"), range, hb.querySelector("output"));
      range.addEventListener("input", () => gauge.setAttribute("hour", range.value)); gauge.setAttribute("hour", range.value);
      // The chart is another site's page, as embedded maps are: serve.mjs has it on the next port.
      chart.src = root.dataset.chart || `http://${location.hostname === "localhost" ? "127.0.0.1" : "localhost"}:${+location.port + 1}/`;
      const bar = hb.querySelector(".cam-c i i"), [play, , mute] = hb.querySelector(".cam-c").children;
      video.addEventListener("timeupdate", () => (bar.style.width = `${(video.currentTime / video.duration) * 100}%`));
      for (const ev of ["play", "pause", "ended"]) video.addEventListener(ev, () => (play.innerHTML = icon(video.paused || video.ended ? "play" : "pause", 15)));
      play.addEventListener("click", () => (video.paused ? video.play().catch(() => {}) : video.pause()));
      mute.addEventListener("click", () => { video.muted = !video.muted; mute.innerHTML = icon(video.muted ? "volume-x" : "volume-2", 15); });
    }
    swing();
  }
  // ---- book a call ----
  const book = document.querySelector(".book"), form = book.querySelector("form"), F = form.elements, sheet = document.querySelector(".sheet");
  F.kind.innerHTML = Object.entries(kinds).map(([k, [l]]) => `<option value="${k}"${k === "cargo" ? " selected" : ""}>${l}</option>`).join("");
  F.berth.innerHTML = quays.map(([q, bs]) => `<optgroup label="${q}">${bs.map(([n]) => `<option${n === "A2" ? " selected" : ""}>${n}</option>`).join("")}</optgroup>`).join("");
  const asked = () => { const [h, m] = F.time.value.split(":"); return { id: ships.length, name: F.ship.value.trim() || "New ship", kind: F.kind.value, loa: 80, draught: +F.draught.value, berth: berths.findIndex((b) => b.n === F.berth.value), arr: +h + m / 60, stay: +F.stay.value, from: "At sea", to: "Not said", agent: "Harbour office", call: `SK-${2204 + ships.length}` }; };
  const track = (r) => r.style.setProperty("--p", `${((r.value - r.min) / (r.max - r.min)) * 100}%`);
  function judge() { // says at once whether the berth works
    const s = asked();
    ships.push(s); const after = ships.find((o) => o.berth === s.berth && o.arr >= s.arr && o.arr < s.arr + s.stay && o !== s), t = trouble(s) || (after && `${after.name} needs ${berths[s.berth].n} at ${clock(after.arr)}.`); ships.pop();
    const p = form.querySelector(".fit"); p.className = `fit${t ? " bad" : ""}`; p.innerHTML = `${icon(t ? "triangle-alert" : "circle-check", 15)}<span>${t || "Water and berth are free."}</span>`;
    form.querySelector("output").textContent = `${s.draught.toFixed(1)} m`; track(F.draught);
  }
  form.addEventListener("input", judge);
  form.addEventListener("submit", () => {
    const s = asked();
    ships.push(s); els.push(make(s)); grab(els[s.id], s);
    form.reset(); form.querySelector(".note").textContent = "";
    show(s); place();
    toast(`${s.name} booked at ${berths[s.berth].n}`);
  });
  const openDialog = (d) => { d.showModal(); if (window.slackwater && new URLSearchParams(location.search).has("play")) parent.focus(); };

  const titles = { board: "Board", harbour: "Harbour", arrivals: "Arrivals", tides: "Tides", inbox: "Inbox" };
  function go(v) {
    root.classList.remove("nav-open");
    if (v === view) return;
    view = v;
    if (v !== "board" && running) stop();
    for (const e of $$("[data-view]")) e.classList.toggle("on", e.dataset.view === v);
    for (const e of $$("[data-go]")) e.dataset.go === v ? e.setAttribute("aria-current", "page") : e.removeAttribute("aria-current");
    $("[data-title]").textContent = titles[v];
    for (const e of $$("[data-for]")) e.hidden = e.dataset.for !== v;
    if (v !== "harbour") video.pause();
    if (v === "inbox") { open.unread = false; paint(); }
    ({ harbour, arrivals, tides, inbox, board: () => { place(); draw(); } })[v]();
  }
  function setQuay(q) {
    quay = q;
    const on = shown();
    berths.forEach((_, i) => { laneEls[i].classList.toggle("off", !on.includes(i)); berthEls[i].classList.toggle("off", !on.includes(i)); });
    if (sel && !on.includes(sel.berth)) sel = null;
    go("board"); place(); paint(); draw();
  }
  function setKind(k) { kind = k; $("[data-kind-now]").textContent = k ? kinds[k][0] : "All ships"; go("board"); place(); }
  $("[data-kinds]").innerHTML = `<button type="button" data-kind="">${icon("ship")}All ships<span>${ships.length}</span></button>${Object.entries(kinds).map(([k, [l, i]]) => `<button type="button" data-kind="${k}">${icon(i)}${l}<span>${ships.filter((s) => s.kind === k).length}</span></button>`).join("")}`;

  // ---- the search and command palette ----
  const find = document.querySelector(".find"), prefs = document.querySelector(".prefs"), input = find.querySelector("input"), list = find.querySelector("ul");
  const theme = (v) => document.querySelector(`[data-theme-seg] [data-v=${v}]`).click();
  const commands = [
    ["Settle clashes", "wand-sparkles", () => { go("board"); settleAll(); }], ["Run the day", "play", run], ["Go to the harbour", "anchor", () => go("harbour")], ["Book a call", "plus", () => { judge(); openDialog(book); }], ["Go to arrivals", "ship", () => go("arrivals")], ["Go to tides", "waves", () => go("tides")],
    ["Go to inbox", "inbox", () => go("inbox")], ["Go to the board", "layout-dashboard", () => go("board")], ["Show all quays", "anchor", () => setQuay("")],
    ["Switch to dark", "moon", () => theme("dark")], ["Switch to light", "sun", () => theme("light")], ["Open settings", "settings", () => openDialog(prefs)],
  ];
  let hits = [], k = 0;
  function fill() {
    const q = input.value.trim().toLowerCase(), hit = (t) => t.toLowerCase().includes(q);
    const cs = commands.filter((c) => hit(c[0])).slice(0, q ? 9 : 4), ss = ships.filter((s) => hit(`${s.name} ${kinds[s.kind][0]} ${berths[s.berth].n} ${s.agent}`)).slice(0, 6);
    hits = q ? [...ss, ...cs] : [...cs, ...ss];
    k = Math.max(0, Math.min(k, hits.length - 1));
    const li = (h) => { const i = hits.indexOf(h), on = i === k ? ' class="on"' : ""; return Array.isArray(h) ? `<li><button type="button"${on} data-i="${i}">${icon(h[1])}${h[0]}</button></li>` : `<li><button type="button"${on} data-i="${i}">${icon(kinds[h.kind][1])}${h.name}<span>${berths[h.berth].n}, ${clock(h.arr)}</span></button></li>`; };
    const group = (l, a) => (a.length ? `<li class="g">${l}</li>${a.map(li).join("")}` : "");
    list.innerHTML = hits.length ? (q ? group("Ships", ss) + group("Commands", cs) : group("Commands", cs) + group("Ships", ss)) : `<li class="none">No ship or command called “${input.value.replace(/</g, "&lt;")}”</li>`;
    list.querySelector(".on")?.scrollIntoView({ block: "nearest" });
  }
  const palette = (on) => { find.classList.toggle("open", on); if (on) { input.value = ""; k = 0; fill(); input.focus(); } else input.blur(); };
  const choose = (h) => { palette(false); if (!h) return; if (Array.isArray(h)) h[2](); else show(h); };
  function show(s) { if (quay && berths[s.berth].quay !== quay) setQuay(""); go("board"); pick(s); }
  input.addEventListener("input", () => { k = 0; fill(); });
  list.addEventListener("click", (e) => { const b = e.target.closest("button"); if (b) choose(hits[+b.dataset.i]); });
  find.addEventListener("click", (e) => { if (e.target === find) find.classList.remove("open"); });
  for (const v of [prefs, book, sheet]) v.addEventListener("click", (e) => { if (e.target === v || e.target.closest("[data-close]")) v.close(); });
  sheet.querySelector("[data-print]").addEventListener("click", () => sheet.querySelector("iframe").contentWindow.print());
  for (const b of prefs.querySelectorAll(".sw")) b.addEventListener("click", () => b.setAttribute("aria-checked", b.getAttribute("aria-checked") !== "true"));
  addEventListener("keydown", (e) => {
    const on = find.classList.contains("open"), typing = (/INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName) || document.activeElement?.isContentEditable);
    if ((e.key === "k" && (e.metaKey || e.ctrlKey)) || (e.key === "/" && !typing)) { e.preventDefault(); palette(!on); }
    else if (e.key === "Escape") palette(false);
    else if (on && e.key === "Enter") { e.preventDefault(); choose(hits[k]); }
    else if (on && (e.key === "ArrowDown" || e.key === "ArrowUp")) { e.preventDefault(); k += e.key === "ArrowDown" ? 1 : -1; fill(); }
  });

  // one listener for everything that is a button in the app
  root.addEventListener("click", (e) => {
    const b = e.target.closest("button, [data-row], [data-sort]"), d = b?.dataset;
    if (!b) return;
    if (d.go) go(d.go);
    else if ("quay" in d) setQuay(d.quay === quay ? "" : d.quay);
    else if ("kind" in d) setKind(d.kind);
    else if ("find" in d) palette(true);
    else if ("settings" in d) openDialog(prefs);
    else if ("book" in d) { judge(); openDialog(book); }
    else if ("sheet" in d) { const f = sheet.querySelector("iframe"); if (!f.src) f.src = f.dataset.src; openDialog(sheet); }
    else if ("settle" in d) settleAll();
    else if ("run" in d) run();
    else if ("deselect" in d) pick(null);
    else if ("ham" in d) root.classList.toggle("nav-open");
    else if (d.toast) toast(d.toast.replace("&", "&amp;"));
    else if (d.tab) { tab = d.tab; arrivals(); }
    else if (d.sort) { up = d.sort === sort ? -up : 1; sort = d.sort; arrivals(); }
    else if (d.row) show(ships[d.row]);
    else if (d.show) { $("#clashes").hidePopover?.(); show(ships[d.show]); }
    else if (d.mail) { open = messages[d.mail]; open.unread = false; paint(); inbox(); }
  });
  root.addEventListener("keydown", (e) => { if (e.key === "Enter" && e.target.dataset.row) show(ships[e.target.dataset.row]); });
  root.addEventListener("submit", (e) => {
    e.preventDefault();
    const i = e.target.querySelector("input");
    if (i.value.trim()) { (open.sent ??= []).push(esc(i.value.trim()).replace(/</g, "&lt;")); inbox(); }
  });
  document.addEventListener("themechange", () => { draw(); if (view === "tides") tides(); });

  place(); paint(); hour(null);
  new ResizeObserver(() => { place(); draw(); }).observe(curve);
}
