import { createPlayer } from "./player";
import type { DomcastPlayer, FitMode, SearchHit } from "./types";

const SPEEDS = [1, 1.25, 1.5, 2];

const ICON_PLAY = `<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M4 2.5l9 5.5-9 5.5z"/></svg>`;
const ICON_PAUSE = `<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M3.5 2.5h3v11h-3zm6 0h3v11h-3z"/></svg>`;
const ICON_SEARCH = `<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/></svg>`;
const ICON_COPY = `<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.2"/><path d="M3 10.5V3.5A1 1 0 014 2.5h6"/></svg>`;

const STYLES = `
:host{display:flex;flex-direction:column;position:relative;background:#111318;color:#f4f5f7;font:12px/1.4 ui-sans-serif,system-ui,-apple-system,sans-serif;overflow:hidden;border-radius:6px;min-height:120px}
.stage{flex:1;position:relative;min-height:0;width:100%}
.bar{display:flex;align-items:center;gap:8px;padding:6px 10px;background:#161922;border-top:1px solid #262b38;user-select:none}
.bar[hidden],.sbar[hidden]{display:none}
button{display:inline-flex;align-items:center;justify-content:center;gap:4px;min-width:28px;height:28px;padding:0 6px;border:0;border-radius:4px;background:transparent;color:#e5e8ef;font:inherit;cursor:pointer;font-variant-numeric:tabular-nums}
button:hover{background:#252a37}
button[aria-pressed="true"]{background:#2a3a5c;color:#93c5fd}
button:focus-visible,input:focus-visible{outline:2px solid #60a5fa;outline-offset:1px}
.scrub{flex:1;height:4px;accent-color:#60a5fa;cursor:pointer;min-width:60px;margin:0}
.time{color:#aeb6c4;font-variant-numeric:tabular-nums;white-space:nowrap;min-width:74px;text-align:center}
.sbar{display:flex;align-items:center;gap:6px;padding:6px 10px;background:#1b1f2b;border-top:1px solid #262b38}
.sinput{flex:1;min-width:0;height:26px;padding:0 8px;border:1px solid #353c4e;border-radius:4px;background:#111318;color:#f4f5f7;font:inherit}
.live[aria-pressed="true"]{color:#f87171}
.scount{color:#aeb6c4;font-variant-numeric:tabular-nums;white-space:nowrap;font-size:11px;min-width:34px;text-align:center}
@media(prefers-reduced-motion:reduce){*{transition:none!important;animation:none!important}}
`;

type LiveLike = DomcastPlayer & { goLive?: () => void; isLive?: () => boolean };

function fmtTime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  const r = s % 60;
  return `${m}:${r < 10 ? "0" : ""}${r}`;
}

export class DomcastPlayerElement extends HTMLElement {
  static observedAttributes = ["src", "controls", "copy-mode", "search", "fit", "autoplay", "loop", "rate"];

  private _player: DomcastPlayer | null = null;
  private _stage: HTMLDivElement;
  private _bar: HTMLDivElement;
  private _playBtn: HTMLButtonElement;
  private _scrub: HTMLInputElement;
  private _timeEl: HTMLSpanElement;
  private _speedBtn: HTMLButtonElement;
  private _liveBtn: HTMLButtonElement;
  private _copyBtn: HTMLButtonElement;
  private _searchBtn: HTMLButtonElement;
  private _sbar: HTMLDivElement;
  private _sinput: HTMLInputElement;
  private _scount: HTMLSpanElement;
  private _unsubs: Array<() => void> = [];
  private _duration = 0;
  private _playing = false;
  private _copyMode = false;
  private _speedIdx = 0;
  private _hits: SearchHit[] = [];
  private _hitIdx = -1;
  private _loadSeq = 0;

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    const style = document.createElement("style");
    style.textContent = STYLES;
    root.appendChild(style);

    this._stage = document.createElement("div");
    this._stage.className = "stage";
    root.appendChild(this._stage);

    this._sbar = document.createElement("div");
    this._sbar.className = "sbar";
    this._sbar.hidden = true;
    this._sinput = document.createElement("input");
    this._sinput.type = "search";
    this._sinput.className = "sinput";
    this._sinput.placeholder = "Search recording…";
    this._sinput.setAttribute("aria-label", "Search recording timeline");
    this._scount = document.createElement("span");
    this._scount.className = "scount";
    this._scount.textContent = "0/0";
    const prevBtn = document.createElement("button");
    prevBtn.type = "button";
    prevBtn.textContent = "↑";
    prevBtn.setAttribute("aria-label", "Previous match");
    const nextBtn = document.createElement("button");
    nextBtn.type = "button";
    nextBtn.textContent = "↓";
    nextBtn.setAttribute("aria-label", "Next match");
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.textContent = "×";
    closeBtn.setAttribute("aria-label", "Close search");
    this._sbar.append(this._sinput, this._scount, prevBtn, nextBtn, closeBtn);
    root.appendChild(this._sbar);

    this._bar = document.createElement("div");
    this._bar.className = "bar";
    this._bar.hidden = true;

    this._playBtn = document.createElement("button");
    this._playBtn.type = "button";
    this._playBtn.innerHTML = ICON_PLAY;
    this._playBtn.setAttribute("aria-label", "Play");

    this._scrub = document.createElement("input");
    this._scrub.type = "range";
    this._scrub.className = "scrub";
    this._scrub.min = "0";
    this._scrub.max = "0";
    this._scrub.value = "0";
    this._scrub.step = "10";
    this._scrub.setAttribute("aria-label", "Seek timeline");

    this._timeEl = document.createElement("span");
    this._timeEl.className = "time";
    this._timeEl.textContent = "0:00 / 0:00";

    this._speedBtn = document.createElement("button");
    this._speedBtn.type = "button";
    this._speedBtn.textContent = "1×";
    this._speedBtn.setAttribute("aria-label", "Playback speed");

    // Live streams (ws://): rejoin the head.
    this._liveBtn = document.createElement("button");
    this._liveBtn.type = "button";
    this._liveBtn.className = "live";
    this._liveBtn.textContent = "● Live";
    this._liveBtn.hidden = true;

    this._copyBtn = document.createElement("button");
    this._copyBtn.type = "button";
    this._copyBtn.innerHTML = ICON_COPY;
    this._copyBtn.setAttribute("aria-label", "Toggle text copy mode");
    this._copyBtn.setAttribute("aria-pressed", "false");

    this._searchBtn = document.createElement("button");
    this._searchBtn.type = "button";
    this._searchBtn.innerHTML = ICON_SEARCH;
    this._searchBtn.setAttribute("aria-label", "Search timeline");
    this._searchBtn.setAttribute("aria-expanded", "false");

    this._bar.append(
      this._playBtn,
      this._scrub,
      this._timeEl,
      this._liveBtn,
      this._speedBtn,
      this._copyBtn,
      this._searchBtn,
    );
    root.appendChild(this._bar);

    this._playBtn.addEventListener("click", () => {
      if (!this._player) return;
      if (this._playing) this._player.pause();
      else this._player.play();
    });

    this._scrub.addEventListener("input", () => {
      if (!this._player) return;
      void this._player.seek(Number(this._scrub.value));
    });

    this._liveBtn.addEventListener("click", () => (this._player as LiveLike | null)?.goLive?.());

    this._speedBtn.addEventListener("click", () => {
      if (!this._player) return;
      this._speedIdx = (this._speedIdx + 1) % SPEEDS.length;
      const r = SPEEDS[this._speedIdx];
      this._player.setRate(r);
      this._speedBtn.textContent = `${r}×`;
    });

    this._copyBtn.addEventListener("click", () => {
      if (!this._player) return;
      this._copyMode = !this._copyMode;
      if (this._copyMode && this._playing) this._player.pause();
      this._player.setCopyMode(this._copyMode);
      this._copyBtn.setAttribute("aria-pressed", String(this._copyMode));
    });

    this._searchBtn.addEventListener("click", () => this.toggleSearch(this._sbar.hidden));
    this._sinput.addEventListener("input", () => this.runSearch());
    this._sinput.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        this.jumpMatch(e.shiftKey ? -1 : 1);
      } else if (e.key === "Escape") {
        this.toggleSearch(false);
      }
    });
    prevBtn.addEventListener("click", () => this.jumpMatch(-1));
    nextBtn.addEventListener("click", () => this.jumpMatch(1));
    closeBtn.addEventListener("click", () => this.toggleSearch(false));

    this.addEventListener("keydown", (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f" && this.hasAttribute("search")) {
        e.preventDefault();
        this.toggleSearch(true);
      } else if (
        e.key === " " &&
        this._player &&
        (e.composedPath()[0] as HTMLElement)?.tagName !== "INPUT"
      ) {
        e.preventDefault();
        if (this._playing) this._player.pause();
        else this._player.play();
      }
    });
  }

  get player(): DomcastPlayer | null {
    return this._player;
  }

  connectedCallback(): void {
    this.syncAttributes();
    const src = this.getAttribute("src");
    if (src && !this._player) {
      void this.load(src);
    }
  }

  disconnectedCallback(): void {
    this._loadSeq++;
    this.teardown();
  }

  attributeChangedCallback(name: string, oldVal: string | null, newVal: string | null): void {
    if (oldVal === newVal) return;
    if (name === "src" && this.isConnected) {
      if (newVal) void this.load(newVal);
      else this.teardown();
      return;
    }
    this.syncAttributes();
  }

  private syncAttributes(): void {
    const showControls = this.hasAttribute("controls");
    const allowCopy = this.hasAttribute("copy-mode");
    const allowSearch = this.hasAttribute("search");
    this._bar.hidden = !showControls;
    this._copyBtn.hidden = !allowCopy;
    this._searchBtn.hidden = !allowSearch;
    if (!allowSearch) this._sbar.hidden = true;
    if (this._player && allowCopy !== this._copyMode && !showControls) {
      this._copyMode = allowCopy;
      this._player.setCopyMode(allowCopy);
      this._copyBtn.setAttribute("aria-pressed", String(allowCopy));
    }
  }

  private async load(src: string): Promise<void> {
    const seq = ++this._loadSeq;
    this.teardown();
    const fitAttr = this.getAttribute("fit") as FitMode | null;
    const rateAttr = Number(this.getAttribute("rate"));
    let player: DomcastPlayer;
    try {
      player = await createPlayer(this._stage, {
        src,
        fit: fitAttr === "cover" || fitAttr === "none" ? fitAttr : "contain",
        copyMode: this.hasAttribute("copy-mode"),
        autoplay: this.hasAttribute("autoplay"),
        loop: this.hasAttribute("loop"),
        rate: Number.isFinite(rateAttr) && rateAttr > 0 ? rateAttr : 1,
      });
    } catch (err) {
      if (seq === this._loadSeq && this.isConnected) {
        this.dispatchEvent(new CustomEvent("error", { detail: err }));
      }
      return;
    }
    if (seq !== this._loadSeq || !this.isConnected) {
      player.destroy();
      return;
    }
    this._player = player;
    const meta = player.meta();
    this._duration = meta.durationMs;
    this._scrub.max = String(meta.durationMs);
    this._timeEl.textContent = `0:00 / ${fmtTime(meta.durationMs)}`;
    this._copyMode = this.hasAttribute("copy-mode");
    this._copyBtn.setAttribute("aria-pressed", String(this._copyMode));
    const live = player as LiveLike;
    this._liveBtn.hidden = !live.goLive;

    this._unsubs.push(
      player.on("time", ({ ms, durationMs }) => {
        this._duration = durationMs;
        this._scrub.max = String(durationMs);
        this._scrub.value = String(Math.round(ms));
        this._timeEl.textContent = `${fmtTime(ms)} / ${fmtTime(durationMs)}`;
        if (live.isLive) this._liveBtn.setAttribute("aria-pressed", String(live.isLive()));
      }),
      player.on("state", ({ playing, rate, copyMode }) => {
        this._playing = playing;
        this._playBtn.innerHTML = playing ? ICON_PAUSE : ICON_PLAY;
        this._playBtn.setAttribute("aria-label", playing ? "Pause" : "Play");
        this._speedBtn.textContent = `${rate}×`;
        this._copyMode = copyMode;
        this._copyBtn.setAttribute("aria-pressed", String(copyMode));
      }),
    );

    this.dispatchEvent(new CustomEvent("load", { detail: meta }));
  }

  private toggleSearch(open: boolean): void {
    this._sbar.hidden = !open;
    this._searchBtn.setAttribute("aria-expanded", String(open));
    if (open) {
      this._sinput.focus();
      this._sinput.select();
    } else {
      this._hits = [];
      this._hitIdx = -1;
      this._scount.textContent = "0/0";
    }
  }

  private runSearch(): void {
    if (!this._player) return;
    this._hits = this._player.search(this._sinput.value);
    if (this._hits.length === 0) {
      this._hitIdx = -1;
      this._scount.textContent = "0/0";
      return;
    }
    this._hitIdx = 0;
    this._scount.textContent = `1/${this._hits.length}`;
    void this._player.seek(this._hits[0].ms);
  }

  private jumpMatch(delta: number): void {
    if (!this._player || this._hits.length === 0) return;
    this._hitIdx = (this._hitIdx + delta + this._hits.length) % this._hits.length;
    this._scount.textContent = `${this._hitIdx + 1}/${this._hits.length}`;
    void this._player.seek(this._hits[this._hitIdx].ms);
  }

  private teardown(): void {
    for (const fn of this._unsubs) fn();
    this._unsubs.length = 0;
    this._player?.destroy();
    this._player = null;
    this._playing = false;
    this._playBtn.innerHTML = ICON_PLAY;
    this._playBtn.setAttribute("aria-label", "Play");
    this._hits = [];
    this._hitIdx = -1;
    this._scount.textContent = "0/0";
    this._scrub.value = "0";
    this._timeEl.textContent = `0:00 / ${fmtTime(this._duration)}`;
  }
}

export function defineDomcastElement(): void {
  if (typeof customElements !== "undefined" && !customElements.get("domcast-player")) {
    customElements.define("domcast-player", DomcastPlayerElement);
  }
}

defineDomcastElement();
