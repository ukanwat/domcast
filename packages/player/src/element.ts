import { createPlayer } from "./player";
import { loadModule } from "./load-media";
import type { DomcastPlayer, FitMode, SearchHit } from "./types";

const SPEEDS = [1, 1.25, 1.5, 2];

const ICON_PLAY = `<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M4 2.5l9 5.5-9 5.5z"/></svg>`;
const ICON_PAUSE = `<svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true"><path d="M3.5 2.5h3v11h-3zm6 0h3v11h-3z"/></svg>`;
const ICON_SEARCH = `<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/></svg>`;
const ICON_COPY = `<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.2"/><path d="M3 10.5V3.5A1 1 0 014 2.5h6"/></svg>`;

// `.wrap` lays out whatever `display` the page gives the element, in the height it has: its own, or
// the content's within its min-height and max-height. (The player's stage is absolute: WebKit
// resolves its 100% against the height .stage had before it grew or shrank.)
const STYLES = `
:host{display:flex;flex-direction:column;position:relative;background:#111318;color:#f4f5f7;font:12px/1.4 ui-sans-serif,system-ui,-apple-system,sans-serif;overflow:hidden;border-radius:6px;min-height:120px}
.wrap{display:flex;flex-direction:column;flex:1;height:100%;width:100%;min-height:inherit;max-height:inherit}
.stage{flex:1;position:relative;min-height:0;width:100%;aspect-ratio:16/10}
[data-dc-stage]{position:absolute!important}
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
.scount{color:#aeb6c4;font-variant-numeric:tabular-nums;white-space:nowrap;font-size:11px;min-width:34px;text-align:center}
@media(prefers-reduced-motion:reduce){*{transition:none!important;animation:none!important}}
`;

/** A player that brings its own control (live streams: a "Live" button), shown in the bar. */
type WithControl = DomcastPlayer & { control?: () => Element };

function fmtTime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  const r = s % 60;
  return `${m}:${r < 10 ? "0" : ""}${r}`;
}

/** Without a DOM (server-side rendering) the module still loads; it defines no element there. */
const Base = (globalThis.HTMLElement || Object) as typeof HTMLElement;

export class DomcastPlayerElement extends Base {
  static observedAttributes = ["src", "controls", "copy-mode", "search", "fit", "autoplay", "loop", "rate", "steps"];

  private _player: DomcastPlayer | null = null;
  private _stage: HTMLDivElement;
  private _bar: HTMLDivElement;
  private _playBtn: HTMLButtonElement;
  private _scrub: HTMLInputElement;
  private _timeEl: HTMLSpanElement;
  private _speedBtn: HTMLButtonElement;
  private _extra: Element | undefined;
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
  /** Between connectedCallback and disconnectedCallback. */
  private _live = false;

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    // Static player chrome (no recorded data): one template, then look the parts up.
    root.innerHTML =
      `<style>${STYLES}</style><div class="wrap"><div class="stage"></div>` +
      `<div class="sbar" hidden><input type="search" class="sinput" placeholder="Search recording…" aria-label="Search recording timeline">` +
      `<span class="scount">0/0</span><button type="button" aria-label="Previous match">↑</button>` +
      `<button type="button" aria-label="Next match">↓</button><button type="button" aria-label="Close search">×</button></div>` +
      `<div class="bar" hidden><button type="button" aria-label="Play">${ICON_PLAY}</button>` +
      `<input type="range" class="scrub" min="0" max="0" value="0" step="10" aria-label="Seek timeline">` +
      `<span class="time">0:00 / 0:00</span>` +
      `<button type="button" aria-label="Playback speed">1×</button>` +
      `<button type="button" aria-label="Toggle text copy mode" aria-pressed="false">${ICON_COPY}</button>` +
      `<button type="button" aria-label="Search timeline" aria-expanded="false">${ICON_SEARCH}</button></div></div>`;
    const q = <T extends Element>(sel: string) => root.querySelector(sel) as T;
    const btn = (label: string) => q<HTMLButtonElement>(`button[aria-label="${label}"]`);
    this._stage = q(".stage");
    this._sbar = q(".sbar");
    this._sinput = q(".sinput");
    this._scount = q(".scount");
    const prevBtn = btn("Previous match");
    const nextBtn = btn("Next match");
    const closeBtn = btn("Close search");
    this._bar = q(".bar");
    this._playBtn = btn("Play");
    this._scrub = q(".scrub");
    this._timeEl = q(".time");
    this._speedBtn = btn("Playback speed");
    this._copyBtn = btn("Toggle text copy mode");
    this._searchBtn = btn("Search timeline");

    this._playBtn.addEventListener("click", () => {
      if (!this._player) return;
      if (this._playing) this._player.pause();
      else this._player.play();
    });

    this._scrub.addEventListener("input", () => {
      if (!this._player) return;
      void this._player.seek(Number(this._scrub.value));
    });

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
    this._live = true;
    this.syncAttributes();
    const src = this.getAttribute("src");
    if (src) void this.load(src);
  }

  disconnectedCallback(): void {
    this._live = false;
    this._loadSeq++;
    this.teardown();
  }

  attributeChangedCallback(name: string, oldVal: string | null, newVal: string | null): void {
    if (oldVal === newVal) return;
    // (Not `isConnected`: an element upgraded in place, or parsed by WebKit, gets its attributes
    // while connected but before connectedCallback, which loads.)
    if (name === "src" && this._live) {
      if (newVal) void this.load(newVal);
      else this.teardown();
      return;
    }
    // Click-through on or off: from the start, with a fresh player.
    if (name === "steps" && this._player && (oldVal === null || newVal === null)) {
      void this.load(this.getAttribute("src")!);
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
        autoplay: this.hasAttribute("autoplay") && !this.hasAttribute("steps"),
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
    // With no height set on it, the element takes the recording's shape, plus its bars.
    this._stage.style.aspectRatio = `${meta.viewport.w}/${meta.viewport.h}`;
    this._duration = meta.durationMs;
    this._scrub.max = String(meta.durationMs);
    this._timeEl.textContent = `0:00 / ${fmtTime(meta.durationMs)}`;
    this._copyMode = this.hasAttribute("copy-mode");
    this._copyBtn.setAttribute("aria-pressed", String(this._copyMode));
    this._extra = (player as WithControl).control?.();
    if (this._extra) this._speedBtn.before(this._extra);

    this._unsubs.push(
      player.on("time", ({ ms, durationMs }) => {
        this._duration = durationMs;
        this._scrub.max = String(durationMs);
        this._scrub.value = String(Math.round(ms));
        this._timeEl.textContent = `${fmtTime(ms)} / ${fmtTime(durationMs)}`;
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

    if (this.hasAttribute("steps")) {
      const m = await loadModule("domcastSteps", "steps.min.js");
      if (seq !== this._loadSeq) return;
      if (m) this._unsubs.push(m.attachSteps(this));
      else {
        // Never a dead still: say it, and leave a player that can be played.
        const err = new Error("domcast: steps.min.js not loaded (no click-through)");
        console.error(err.message);
        this._bar.hidden = false;
        this.dispatchEvent(new CustomEvent("error", { detail: err }));
      }
    }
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
    this._extra?.remove();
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
