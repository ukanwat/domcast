// Glue between the native window and <domcast-player>. Talks to Rust only through
// wry's window.ipc.postMessage; Rust calls window.dcastLoad(src) to swap recordings.
(() => {
  "use strict";
  const cfg = window.__dcastViewer || {};
  const el = document.getElementById("player");
  const empty = document.getElementById("empty");
  const err = document.getElementById("err");
  const post = (msg) => {
    if (window.ipc) window.ipc.postMessage(JSON.stringify(msg));
  };
  const isMac = /Mac/.test(navigator.platform);
  document.getElementById("okey").textContent = isMac ? "⌘O" : "Ctrl+O";

  let seq = 0;

  function show(which) {
    el.hidden = which !== "player";
    empty.hidden = which !== "empty";
    err.hidden = which !== "err";
  }

  function fail(message) {
    document.getElementById("errtext").textContent = String(message);
    show("err");
    post({ t: "error", msg: String(message) });
  }

  // Wait for the replayed document's web fonts and two frames of layout.
  async function settled() {
    const frame = el.shadowRoot && el.shadowRoot.querySelector("iframe");
    try {
      if (frame && frame.contentDocument) await frame.contentDocument.fonts.ready;
    } catch {
      /* fonts API unavailable */
    }
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  }

  window.dcastFail = fail;

  window.dcastLoad = (src) => {
    seq++;
    if (!src) {
      el.removeAttribute("src");
      show("empty");
      post({ t: "ready", empty: true });
      return;
    }
    // copy-mode on the element both shows the toggle and starts in copy mode, so add
    // it only after load unless copy mode was asked for.
    if (cfg.copyMode) el.setAttribute("copy-mode", "");
    else el.removeAttribute("copy-mode");
    if (cfg.loopPlayback) el.setAttribute("loop", "");
    show("player");
    el.setAttribute("src", src);
  };

  el.addEventListener("load", async (e) => {
    const mine = seq;
    const p = el.player;
    if (!p) return;
    el.setAttribute("copy-mode", "");
    try {
      if (cfg.startMs > 0) await p.seek(cfg.startMs);
      else await p.seek(0);
      await settled();
    } catch (x) {
      fail(x && x.message ? x.message : x);
      return;
    }
    if (mine !== seq) return;
    if (cfg.autoplay && !cfg.snapshot) p.play();
    el.focus();
    post({ t: "ready", title: (e.detail && e.detail.title) || "" });
  });

  el.addEventListener("error", (e) => {
    const d = e.detail;
    fail(d && d.message ? d.message : d || "unknown error");
  });

  document.addEventListener("keydown", (e) => {
    const mod = e.metaKey || e.ctrlKey;
    const k = e.key.toLowerCase();
    if (mod && k === "o") {
      e.preventDefault();
      if (!cfg.nativeMenu) post({ t: "open" });
      return;
    }
    if (el.hidden || !el.player) return;
    // Keys pressed while the page body has focus: forward the player's own shortcuts.
    if (e.target === el) return;
    if ((mod && k === "f") || e.key === " ") {
      e.preventDefault();
      el.dispatchEvent(
        new KeyboardEvent("keydown", { key: e.key, metaKey: e.metaKey, ctrlKey: e.ctrlKey }),
      );
    } else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      const scrub = el.shadowRoot.querySelector(".scrub");
      const now = scrub ? Number(scrub.value) : 0;
      void el.player.seek(Math.max(0, now + (e.key === "ArrowLeft" ? -5000 : 5000)));
    }
  });

  // Swallow drops at the DOM level too (Rust handles the file paths).
  for (const type of ["dragover", "drop"]) {
    window.addEventListener(type, (e) => e.preventDefault());
  }

  window.dcastLoad(cfg.src);
})();
