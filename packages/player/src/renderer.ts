import {
  CSP_POLICY,
  SANDBOX_ATTR,
  isForbiddenAttr,
  isForbiddenMeta,
  isForbiddenNode,
  isForbiddenTag,
  resolveAssetUrl,
  sanitizeAttrValue,
  sanitizeCss,
  sheetTextRef,
} from "./sanitize";
import type {
  AssetTracker,
  AudioTrack,
  CssPayload,
  DcastDocument,
  DcastEvent,
  DcastViewport,
  DomNode,
  FrameSnapshot,
  InpPayload,
  InputState,
  MutPayload,
  PtrPayload,
  ScrPayload,
  SelPayload,
  StyleSheetRecord,
  TopLayerState,
} from "./types";
import type { MediaExt } from "./media";

const SVG_NS = "http://www.w3.org/2000/svg";
const MATH_NS = "http://www.w3.org/1998/Math/MathML";
const XLINK_NS = "http://www.w3.org/1999/xlink";

export interface InternalCursor {
  x: number;
  y: number;
  down: boolean;
  clicking: boolean;
  targetId?: number;
  selector?: string;
  label?: string;
}

export interface RendererOptions {
  doc: DcastDocument;
  assetUrls: Map<string, string>;
  /** Text of the `text/css` assets, by hash (stylesheet text is stored as assets). */
  cssTexts?: Map<string, string>;
  /** Records writes that use assets not here yet (a live stream's arrive later). */
  tracker?: AssetTracker;
  copyMode: boolean;
  syncAnimations: boolean;
  muted?: boolean;
  onViewportChange?: (vp: DcastViewport) => void;
  onEmitEvent?: (ev: DcastEvent) => void;
  onLink?: (href: string, nodeId: number | undefined, ms: number) => void;
  /** The viewer's own pointer drives `:hover`/`:active`, the cursor shape and selection in the
   *  replica (live control). Recorded hover/active sets and selections are then not applied. */
  localPointer?: boolean;
}

interface PendingFrame {
  iframe: HTMLIFrameElement;
  id: number;
  frame: FrameSnapshot;
}

interface AudioEntry {
  el: HTMLAudioElement;
  track: AudioTrack;
}

/** CSSStyleSheet constructor of the realm that owns `doc` (cross-realm constructed sheets throw NotAllowedError). */
function sheetCtor(doc: Document): typeof CSSStyleSheet | undefined {
  const C = (doc.defaultView as (Window & typeof globalThis) | null)?.CSSStyleSheet;
  return C && typeof C.prototype.replaceSync === "function" ? C : undefined;
}

/** Scrollbars as the recorded browser drew them, on every scroller (a scrollbar narrows its
 *  scroller's content and moves everything in it, so clicks would land elsewhere). */
type Bars = FrameSnapshot["scrollbars"];

function barsCss(bars: Bars): string {
  // Hidden by the browser (headless Chrome): no scrollbar takes room, whatever the page's
  // scrollbar styles, except a gutter the page asks for (`scrollbar-gutter: stable` keeps the
  // classic width in such a browser, on any element): the sanitizer gives those declarations
  // `--dc-sw:auto` (not inherited), so only overflow-driven bars vanish.
  if (bars === "hidden") {
    return `@property --dc-sw{syntax:"*";inherits:false;initial-value:none}*{scrollbar-width:var(--dc-sw)!important}`;
  }
  // Overlay: no room taken unless the page styles them (its rules win over these). A classic
  // gutter: N px likewise. (Chromium and WebKit; Firefox cannot set a pixel width.)
  const w = bars === "overlay" ? 0 : bars?.gutter;
  return w === undefined ? "" : `:where(*)::-webkit-scrollbar{width:${w}px;height:${w}px;}`;
}

/** Player base style of one replayed document: copy-mode selection, canvas layout, that
 *  document's recorded scrollbar gutter (`gutter` px; 0 = the recording had none, so no replay
 *  scrollbars either; undefined = not recorded, so the browser default) and the browser's
 *  scrollbars (`bars`, see `barsCss`). The recorded color scheme is not set here: it is the
 *  page's preference, applied once on the replay <iframe> element, from which every document
 *  and nested frame inherits it exactly as live. */
function baseCss(select: string, gutter: number | undefined, bars: string, live?: boolean): string {
  return (
    // Scroll offsets are recorded state (`scroll`, `scr`): the replay never moves them by itself,
    // so no scroll anchoring (the live page's anchoring is already in the recorded offsets).
    // CSS transitions are history (they start from the style before a change, which a seek never
    // had): a replay starts none, so every path shows a change's end state. In live control the
    // viewer's own pointer state is a real change in the replica and transitions as in a browser
    // (the live player ends at once every transition a recorded change starts).
    `*{overflow-anchor:none!important}${__LIVE__ && live ? "" : "*,::before,::after{transition:none!important}"}html,body{user-select:${select};-webkit-user-select:${select};}` +
    // Without scripts a <canvas> renders as its fallback content (an empty inline box). Lay it out
    // like the live replaced canvas: natural size and ratio from its width/height attributes
    // (author CSS still wins), baseline at its bottom, fallback content invisible, and no new
    // stacking context (so no paint/content-visibility containment). Its pixels are its background
    // (media.min.js). (A replay has no <video>: see buildNode.)
    "canvas{display:inline-block;contain:size;contain-intrinsic-size:attr(width px,300px) attr(height px,150px);aspect-ratio:attr(width type(<number>),300)/attr(height type(<number>),150);width:fit-content;min-width:0;min-height:0;overflow:hidden;white-space:nowrap;text-indent:-99in}canvas>*{display:none!important}" +
    // The recorded gutter is the document scroller's only: inner scrollers keep their own (a
    // global ::-webkit-scrollbar rule also removed theirs, e.g. a `scrollbar-gutter: stable` box).
    (gutter === undefined ? "" : gutter ? ":root{scrollbar-gutter:stable;--dc-sw:auto}" : "html{scrollbar-width:none}") +
    bars
  );
}

/** Realm-safe ShadowRoot check: replay nodes live in the iframe's realm, so `instanceof
 *  ShadowRoot` (the host page's constructor) is always false for them. */
function isShadowRoot(n: unknown): n is ShadowRoot {
  return !!n && (n as Node).nodeType === 11 && "host" in (n as object);
}

function supportsAdoptedSheets(target: Document | ShadowRoot): boolean {
  const doc = target.nodeType === 9 ? (target as Document) : (target as ShadowRoot).ownerDocument;
  return !!sheetCtor(doc) && "adoptedStyleSheets" in target;
}

/** Realm-independent check (instanceof fails across the replay iframe boundary). */
function isConstructedSheet(x: unknown): x is CSSStyleSheet {
  return !!x && typeof (x as CSSStyleSheet).replaceSync === "function";
}

/** The live CSSOM sheet behind a sheetMap entry, if any. */
function liveSheet(x: CSSStyleSheet | HTMLStyleElement | undefined): CSSStyleSheet | null {
  if (!x) return null;
  if (isConstructedSheet(x)) return x;
  return (x as HTMLStyleElement).sheet ?? null;
}

/** Find the index of the latest keyframe event with timestamp <= `ms`. Returns -1 if none. */
export function findKeyframeIndex(kfIndices: number[], events: DcastEvent[], ms: number): number {
  let lo = 0;
  let hi = kfIndices.length - 1;
  let ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    const evIdx = kfIndices[mid];
    if (events[evIdx][0] <= ms) {
      ans = evIdx;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans;
}

/** The replay's hard CSP, as a <meta> for `doc`'s <head>. */
function cspMeta(doc: Document): HTMLMetaElement {
  const csp = doc.createElement("meta");
  csp.httpEquiv = "Content-Security-Policy";
  csp.content = CSP_POLICY;
  return csp;
}

function setElementAttr(
  el: Element,
  tag: string,
  name: string,
  rawValue: string,
  resolveUrl: (u: string) => string,
): void {
  const lowerTag = tag.toLowerCase();
  const lowerName = name.toLowerCase();

  // Never allow <link rel="stylesheet"> to fetch external stylesheets
  if (lowerTag === "link" && lowerName === "href") {
    const rel = (el.getAttribute("rel") || "").toLowerCase();
    if (rel.includes("stylesheet") || rawValue.startsWith("http://") || rawValue.startsWith("https://")) {
      return;
    }
  }

  // A replay holds its images in memory: load them eagerly so seek() can wait for them.
  if (lowerName === "loading") return;

  const val = sanitizeAttrValue(tag, name, rawValue, resolveUrl);
  if (val === null) return;

  try {
    if (lowerName === "xlink:href") {
      el.setAttributeNS(XLINK_NS, name, val);
    } else {
      // A <video> is an <img> (see buildNode): its file plays host-side (`data-dc-src`,
      // media.min.js) and its poster is the image until then. Its other media attributes do
      // nothing on an image.
      el.setAttribute((el.hasAttribute("data-dc-video") && { src: "data-dc-src", poster: "src" }[lowerName]) || name, val);
    }
  } catch {
    // Ignore rare invalid XML attribute names in recorded markup
  }
}

export class DcastRenderer {
  #rootGutter: number | undefined;
  #bars = "";
  /** The newest document's iframe (events apply to it), and the one shown. A new document is
   *  built in its own iframe, out of sight, and replaces the shown one when its gate opens, as a
   *  browser keeps the old page on screen until the new one can paint (paint holding). */
  iframe: HTMLIFrameElement;
  onScreen: HTMLIFrameElement;
  readonly #stage: HTMLElement;
  readonly #dcast: DcastDocument;
  readonly #assetUrls: Map<string, string>;
  readonly #resolveUrl: (u: string) => string;
  readonly #kfIndices: number[] = [];
  #indexed = 0;
  readonly #vpChanged?: (vp: DcastViewport) => void;
  readonly #emitEvent?: (ev: DcastEvent) => void;

  #copyMode: boolean;
  // Live-only members (`__LIVE__`: player-live.min.js; player.min.js is built without them).
  #localPointer?: boolean;
  #syncAnimations: boolean;
  #muted: boolean;
  #playing = false;
  #rate = 1;

  #nodeMap = new Map<number, Node>();
  #nodeToId = new WeakMap<Node, number>();
  #frameDocs = new Map<number, Document>();
  /** Shadow roots built this epoch: `getAnimations()` of a document leaves out theirs. */
  #shadows = new Set<ShadowRoot>();
  /** Every animation the replay has had this epoch that still applies (see animations()). */
  #anims = new Set<Animation>();
  #sheetMap = new Map<number, CSSStyleSheet | HTMLStyleElement>();
  #sheetCssText = new Map<number, string>();
  /** `<style>` elements: their text children's ids and recorded values, in order. */
  #styleTexts = new Map<Element, Array<[number, string]>>();
  #styleOfText = new Map<number, Element>();
  readonly #cssTexts: Map<string, string>;
  #barSheets = new WeakMap<Document, CSSStyleSheet>();
  #gateFor?: Document;
  #gateLoad?: Promise<unknown>;
  gated = false;
  #tracker?: AssetTracker;
  #topLayerIds = new Set<number>();

  /** Elements currently carrying each recorded-state token of `data-dc-s` (`hover`, `focus`, ...). */
  #stateEls = new Map<string, Element[]>();
  /** Recorded scroll offset of each scroller (0 = the top document) at the current time. */
  #scrollState = new Map<number, [number, number]>();
  /** Scrollers the live viewer is scrolling itself: recorded offsets leave them alone. */
  declare held?: { has(el: Element): boolean };
  /** The viewer's own pointer (live control) is over `n`, a button down or not: the same state a
   *  recorded pointer sets, so `:hover` and `:active` follow it at once. */
  declare pointer: (n: Node | null, down: boolean) => void;
  /** The viewer's own window is the page's new viewport (live control): the replica takes it at
   *  once and reflows, as a browser does; the page's own layout follows. */
  declare viewTo: (w: number, h: number) => void;
  /** Recorded box size of each `content-visibility: auto` element (its skipped size is engine state). */
  #sizeState = new Map<number, number[] | null>();
  #docUrl = new WeakMap<Document, string>();
  readonly #linkClicked?: RendererOptions["onLink"];

  #injectedSeq = 0;
  #injectedCss = new Map<number, string>();
  #injectedStyleEls = new Map<number, HTMLStyleElement>();

  /** When each node last changed on the timeline (built, or its attributes), and the time of what is being applied. */
  #touched = new WeakMap<Node, number>();
  #nowMs = 0;
  /** Animations the player paused (not the page). */
  #frozen = new WeakSet<Animation>();
  #audioEntries: AudioEntry[] = [];
  /** Pixel tiles + synced media (`media.min.js`), set once loaded. */
  media: MediaExt | null = null;
  #audioInitialized = false;

  #currentKfIdx = -1;
  #currentEventIdx = 0;
  #currentMs = -1;
  #viewport: DcastViewport;
  #colorScheme: "light" | "dark";
  #baseStyleEl: HTMLStyleElement | null = null;
  #fontsEl?: HTMLStyleElement;

  #cursorState: InternalCursor = {
    x: 0,
    y: 0,
    down: false,
    clicking: false,
  };

  constructor(stageEl: HTMLElement, opts: RendererOptions) {
    this.#dcast = opts.doc;
    this.#assetUrls = opts.assetUrls;
    this.#copyMode = opts.copyMode;
    this.#syncAnimations = opts.syncAnimations;
    this.#muted = opts.muted ?? false;
    this.#vpChanged = opts.onViewportChange;
    this.#emitEvent = opts.onEmitEvent;
    this.#linkClicked = opts.onLink;
    this.#cssTexts = opts.cssTexts ?? new Map();
    if (__LIVE__) {
      this.#localPointer = opts.localPointer;
      this.#tracker = opts.tracker;
      this.pointer = (n, down) => {
        const c = this.#chain(0, n);
        this.#setState("hover", c);
        this.#setState("active", down ? c : []);
      };
      this.viewTo = (w, h) => this.#setViewport({ ...this.#viewport, w, h });
    }
    this.#resolveUrl = (u: string) => {
      const url = resolveAssetUrl(u, this.#assetUrls);
      const t = u.trim();
      // An asset not here yet (a live stream's bytes may land after the state using them).
      if (__LIVE__ && url === t && t.startsWith("dcast://a/")) this.#tracker?.miss(t.slice(10));
      return url;
    };

    this.#viewport = { ...opts.doc.meta.viewport };
    this.#colorScheme = opts.doc.meta.colorScheme || "light";

    this.reindex();

    // Hard sandbox: NEVER allow-scripts, allow-forms, allow-popups, allow-top-navigation
    const iframe = document.createElement("iframe");
    iframe.setAttribute("sandbox", SANDBOX_ATTR);
    iframe.setAttribute("tabindex", this.#copyMode ? "0" : "-1");
    iframe.setAttribute("aria-label", opts.doc.meta.title || "DOM recording replay");
    const s = iframe.style;
    s.cssText = "border:0;display:block;position:absolute;top:0;left:0;margin:0;padding:0;transform-origin:0 0";
    s.width = `${this.#viewport.w}px`;
    s.height = `${this.#viewport.h}px`;
    s.background = this.#colorScheme === "dark" ? "#0d1117" : "#fff";
    s.pointerEvents = this.#copyMode || (__LIVE__ && this.#localPointer) ? "auto" : "none";

    stageEl.appendChild(iframe);
    this.#stage = stageEl;
    this.iframe = this.onScreen = iframe;
  }

  /** Index keyframes appended to `doc.events` since the last call (live streams). */
  reindex(): void {
    const events = this.#dcast.events;
    for (; this.#indexed < events.length; this.#indexed++) {
      if (events[this.#indexed][1] === "kf") this.#kfIndices.push(this.#indexed);
    }
  }

  getDoc(): Document | null {
    return this.iframe.contentDocument;
  }

  getViewport(): DcastViewport {
    return this.#viewport;
  }

  getCursor(): InternalCursor {
    return { ...this.#cursorState };
  }

  getCurrentMs(): number {
    return Math.max(0, this.#currentMs);
  }

  /** The documents of the frames inside the replica. */
  frameDocs(): Iterable<Document> {
    return this.#frameDocs.values();
  }

  byId(id: number): Node | null {
    return this.#nodeMap.get(id) ?? null;
  }

  idOf(node: Node): number | null {
    // (A node of the document still shown while the next one is built is no longer the page's.)
    const id = this.#nodeToId.get(node);
    return id !== undefined && this.#nodeMap.get(id) === node ? id : null;
  }

  query(selector: string): Element | null {
    const doc = this.getDoc();
    if (!doc) return null;
    try {
      const direct = doc.querySelector(selector);
      if (direct) return direct;
    } catch {
      return null;
    }
    // Pierce open ShadowRoots reconstructed during replay, in document order (the selector is
    // valid: the document's query above did not throw).
    const searchRoot = (root: ParentNode): Element | null => {
      for (const el of root.querySelectorAll("*")) {
        const sr = el.shadowRoot;
        const hit = sr && (sr.querySelector(selector) || searchRoot(sr));
        if (hit) return hit;
      }
      return null;
    };
    return searchRoot(doc);
  }

  setCopyMode(enabled: boolean): void {
    this.#copyMode = enabled;
    this.iframe.style.pointerEvents = enabled || (__LIVE__ && this.#localPointer) ? "auto" : "none";
    this.iframe.setAttribute("tabindex", enabled ? "0" : "-1");
    this.#updateBaseStyle();
  }

  injectCSS(css: string): () => void {
    const id = ++this.#injectedSeq;
    const clean = sanitizeCss(css, this.#resolveUrl);
    this.#injectedCss.set(id, clean);
    this.#mountInjectedStyle(id, clean);
    return () => {
      this.#injectedCss.delete(id);
      const el = this.#injectedStyleEls.get(id);
      if (el) {
        el.remove();
        this.#injectedStyleEls.delete(id);
      }
    };
  }

  /**
   * Deterministic O(1) seek using binary search over keyframes.
   * Rebuilds from prior keyframe on backward jump or keyframe boundary crossing;
   * applies only incremental deltas when moving forward within the same keyframe epoch.
   */
  seek(targetMs: number, emit = false): void {
    const duration = this.#dcast.meta.durationMs;
    const ms = Math.max(0, Math.min(targetMs, duration > 0 ? duration : targetMs));
    const events = this.#dcast.events;
    const kfIdx = findKeyframeIndex(this.#kfIndices, events, ms);

    if (kfIdx === -1) {
      // No keyframe at or before ms — ensure empty sandboxed CSP document exists
      if (this.#currentKfIdx !== -2) {
        const doc = this.getDoc();
        if (doc) this.#ensureSafeHead(doc);
        this.#currentKfIdx = -2;
      }
      this.#currentMs = ms;
      this.#syncAudio(ms);
      return;
    }

    const mustRebuild =
      this.#currentMs < 0 ||
      ms < this.#currentMs ||
      kfIdx !== this.#currentKfIdx;

    if (mustRebuild) {
      const kfEvent = events[kfIdx];
      if (kfEvent[1] === "kf") {
        this.#nowMs = kfEvent[0];
        this.#applyKeyframe(kfEvent[2].frame);
        this.#restoreState(kfIdx);
      }
      this.#currentKfIdx = kfIdx;
      this.#currentEventIdx = kfIdx + 1;
    }

    while (
      this.#currentEventIdx < events.length &&
      events[this.#currentEventIdx][0] <= ms
    ) {
      const ev = events[this.#currentEventIdx++];
      this.#applyEvent(ev, emit);
    }
    this.#applyState();

    this.#currentMs = ms;

    if (this.#syncAnimations) {
      this.#scrubAnimations(ms);
    }
    this.#syncAudio(ms);
  }

  /**
   * Resolves once the frame of the last seek() is complete: images decoded
   * and fonts loaded, so the next paint (any screenshot) shows exactly that frame; rejects
   * (`nodes`: their ids) if an image can't be shown. It does not wait for
   * requestAnimationFrame, which never fires in hidden or frameless (headless --dump-dom) views.
   */
  async settle(): Promise<void> {
    const doc = this.getDoc();
    const waits: Promise<unknown>[] = [];
    const bad: number[] = [];
    if (doc) {
      void doc.body?.offsetWidth; // style + layout, so the fonts the frame uses start loading
      for (const [id, n] of this.#nodeMap) {
        const img = n as HTMLImageElement;
        const src = img.getAttribute?.("src");
        // In a live stream an image whose bytes are still on the way keeps its ref (the tracker
        // shows it when they land): not a failure.
        if (n.nodeName === "IMG" && img.decode && src && !(__LIVE__ && this.#tracker && src.startsWith("dcast:"))) waits.push(img.decode().catch(() => bad.push(id)));
      }
      if (doc.fonts) waits.push(doc.fonts.ready);
    }
    // The frame is on screen once its document's gate opened (a file's opens once its fonts load).
    if (this.#gateLoad) waits.push(this.#gateLoad);
    await Promise.all(waits);
    // Fonts and images change layout: offsets a shorter layout clamped now fit.
    this.#applyState();
    if (bad[0]) throw Object.assign(Error(`domcast: images ${bad} could not be shown`), { nodes: bad });
  }

  #syncAudio(ms: number): void {
    this.#syncTracks(ms);
    this.media?.sync(ms, this.#playing, this.#rate, this.#muted);
  }

  syncPlaybackState(playing: boolean, rate: number, ms: number): void {
    this.#playing = playing;
    this.#rate = rate;
    if (this.#syncAnimations) this.#scrubAnimations(ms);
    this.#syncAudio(ms);
  }

  destroy(): void {
    for (const entry of this.#audioEntries) {
      try {
        entry.el.pause();
        entry.el.removeAttribute("src");
        entry.el.load?.();
      } catch {
        // Ignore teardown errors
      }
    }
    this.#audioEntries.length = 0;
    this.media?.destroy();
    this.#nodeMap.clear();
    this.#frameDocs.clear();
    this.#sheetMap.clear();
    this.#sheetCssText.clear();
    this.#injectedStyleEls.clear();
    this.#injectedCss.clear();
    this.iframe.remove();
    this.onScreen.remove();
  }

  #ensureSafeHead(doc: Document): HTMLHeadElement {
    let html = doc.documentElement;
    if (!html) {
      html = doc.createElement("html");
      doc.appendChild(html);
    }
    let head = doc.head;
    if (!head) {
      head = doc.createElement("head");
      html.insertBefore(head, html.firstChild);
    }
    // Always inject hard CSP as first child of <head>
    head.querySelector('meta[http-equiv="Content-Security-Policy"]')?.remove();
    head.prepend(cspMeta(doc));
    return head;
  }

  #updateBaseStyle(): void {
    if (!this.#baseStyleEl) return;
    const select = this.#copyMode ? "text" : (__LIVE__ && this.#localPointer) ? "auto" : "none";
    this.#baseStyleEl.textContent = baseCss(select, this.#rootGutter, this.#bars, __LIVE__ && this.#localPointer);
  }

  #mountInjectedStyle(id: number, css: string): void {
    const doc = this.getDoc();
    if (!doc || !doc.head) return;
    let el = this.#injectedStyleEls.get(id);
    if (!el) {
      el = doc.createElement("style");
      el.setAttribute("data-dc-inject", String(id));
      this.#injectedStyleEls.set(id, el);
    }
    el.textContent = css;
    doc.head.appendChild(el);
  }

  #resetEpochState(): void {
    this.#nodeMap.clear();
    this.#frameDocs.clear();
    this.#shadows.clear();
    this.#anims.clear();
    this.#sheetMap.clear();
    this.#sheetCssText.clear();
    this.#barSheets = new WeakMap();
    this.#styleTexts.clear();
    this.#styleOfText.clear();
    if (__LIVE__) this.#tracker?.reset();
    this.#topLayerIds.clear();
    this.#stateEls.clear();
    this.#scrollState.clear();
    this.#sizeState.clear();
    this.#injectedStyleEls.clear();
  }

  #applyKeyframe(frame: FrameSnapshot): void {
    if (this.iframe === this.onScreen) {
      // (A copy of the shown iframe's element: its sandbox, size, transform; not its document.)
      const f = this.iframe.cloneNode() as HTMLIFrameElement;
      f.style.visibility = "hidden";
      this.#stage.appendChild((this.iframe = f));
    }
    const doc = this.getDoc();
    if (doc) this.#renderFrameIntoDocument(doc, frame, true);
    // A new document: its first paint waits at the gate.
    this.#gateFor = this.#gateLoad = undefined;
    this.gate();
  }

  #renderFrameIntoDocument(
    doc: Document,
    frame: FrameSnapshot,
    isRoot: boolean,
  ): void {
    if (isRoot) {
      this.#resetEpochState();
      this.#setViewport(frame.vp);
      this.#colorScheme = frame.colorScheme || this.#dcast.meta.colorScheme || "light";
      this.iframe.style.background = this.#colorScheme === "dark" ? "#0d1117" : "#fff";
      // A frame's `prefers-color-scheme` follows its iframe element's used color-scheme, so the
      // recorded scheme applies whatever the host page's or viewer's preference is.
      this.iframe.style.colorScheme = this.#colorScheme;
    }

    // The document mode comes only from parsing: a doctype inserted later never leaves quirks
    // mode. Re-create the document so it parses in the recorded mode.
    const tree = frame.tree;
    const wantsStandards =
      !!tree && tree[1] === "#doc" && ((tree[3] as DomNode[] | undefined) || []).some((c) => c[1] === "#d");
    if ((doc.compatMode === "CSS1Compat") !== wantsStandards) {
      try {
        doc.open();
        doc.write(`${wantsStandards ? "<!DOCTYPE html>" : ""}<html><head></head><body></body></html>`);
        doc.close();
      } catch {
        // Keep the existing document if it cannot be rewritten
      }
    }

    // A replay is a closed document: clicks never navigate it or change its recorded state (links
    // are reported via onLink). document.open() drops listeners, so (re)add them on every render.
    doc.addEventListener("click", this.#onClick, true);
    doc.addEventListener("auxclick", this.#onClick, true);
    this.#docUrl.set(doc, frame.url);

    const head = this.#ensureSafeHead(doc);
    let body = doc.body;
    if (!body) {
      body = doc.createElement("body");
      doc.documentElement.appendChild(body);
    }

    // Clear the previous document: <html> keeps only <head> and <body> (any other recorded child
    // of <html> is rebuilt below, never kept from the last render), both emptied
    doc.documentElement.replaceChildren(head, body);
    head.replaceChildren();
    body.replaceChildren();

    // Remove previous attributes on html/head/body
    for (const target of [doc.documentElement, head, body]) {
      while (target.attributes.length > 0) {
        target.removeAttribute(target.attributes[0].name);
      }
    }

    // Re-insert hard CSP meta FIRST
    head.appendChild(cspMeta(doc));

    // Base style: this document's own recorded gutter (the top document predates the field in
    // older files: keep a stable gutter there) and copy-mode user-select
    const baseStyle = doc.createElement("style");
    baseStyle.setAttribute("data-dc-base", "");
    const select = isRoot && this.#copyMode ? "text" : isRoot && (__LIVE__ && this.#localPointer) ? "auto" : "none";
    const gutter = isRoot ? frame.scrollbar ?? 1 : frame.scrollbar;
    // The browser's scrollbars are the same in every document it shows.
    const bars = isRoot ? barsCss(frame.scrollbars) : this.#bars;
    if (isRoot) {
      this.#rootGutter = gutter;
      this.#bars = bars;
    }
    baseStyle.textContent = baseCss(select, gutter, bars, __LIVE__ && this.#localPointer);
    head.appendChild(baseStyle);
    if (isRoot) this.#baseStyleEl = baseStyle;
    // The recorded browser's platform fonts, before the page's sheets: its own @font-face win.
    // A player style like the base one (a shallow clone: its data-dc-base mark, no text).
    const fonts = head.appendChild(baseStyle.cloneNode() as HTMLStyleElement);
    this.#setSheetText(fonts, frame.fonts || "");
    if (isRoot) this.#fontsEl = fonts;

    // Reset adoptedStyleSheets
    if (supportsAdoptedSheets(doc)) {
      try {
        doc.adoptedStyleSheets = [];
      } catch {
        // Ignore
      }
    }

    const pendingFrames: PendingFrame[] = [];
    const localSheets = new Map<number, CSSStyleSheet | HTMLStyleElement>();

    // Apply recorded stylesheets
    const adoptedMap = new Map<number, StyleSheetRecord>();
    for (const sheet of frame.sheets || []) {
      if (sheet.adopted) {
        adoptedMap.set(sheet.id, sheet);
      } else {
        const styleEl = this.#createSheetStyleEl(doc, sheet);
        head.appendChild(styleEl);
        localSheets.set(sheet.id, styleEl);
        if (isRoot) {
          this.#sheetMap.set(sheet.id, styleEl);
          this.#sheetCssText.set(sheet.id, styleEl.textContent || "");
        }
      }
    }

    // Build DOM tree
    const rootTree = frame.tree;
    if (rootTree && rootTree[1] === "#doc") {
      this.#registerNode(rootTree[0], doc);
      const children = (rootTree[3] as DomNode[] | undefined) || [];
      for (const child of children) {
        if (child[1] === "#d") {
          this.#applyDoctype(doc, child[2] as string);
          this.#registerNode(child[0], doc.doctype || doc);
        } else if (child[1].toLowerCase() === "html") {
          this.#populateHtmlNode(doc, head, body, child, isRoot, pendingFrames, adoptedMap);
        } else {
          this.#buildInto(doc, body, [child], undefined, isRoot, pendingFrames, adoptedMap);
        }
      }
    } else if (rootTree) {
      this.#buildInto(doc, body, [rootTree], undefined, isRoot, pendingFrames, adoptedMap);
    }

    // Apply document-level adoptedStyleSheets in exact order
    // Absent = the document adopts nothing (shadow roots list their own adopted sheets).
    const docAdoptedIds = frame.adoptedSheets || [];
    this.#applyAdoptedSheets(doc, head, docAdoptedIds, adoptedMap, isRoot);

    // Also store adopted sheets that weren't referenced yet into sheetMap
    if (isRoot) {
      for (const [sid, rec] of adoptedMap) {
        if (!this.#sheetMap.has(sid)) {
          let sheet: CSSStyleSheet | HTMLStyleElement;
          if (supportsAdoptedSheets(doc)) sheet = new (sheetCtor(doc)!)();
          else (sheet = doc.createElement("style")).setAttribute("data-dc-adopted", String(sid));
          this.#keepSheet(sid, sheet, rec.css);
        }
      }
    }

    this.#renderFrames(pendingFrames);

    // Restore live form input states
    if (frame.inputs) {
      for (const inp of frame.inputs) {
        this.#applyInputState(inp);
      }
    }

    // Restore top-layer dialogs/popovers
    if (isRoot && frame.topLayer) {
      this.#applyTopLayer(frame.topLayer);
    }

    // Scroll position: state, applied once the whole frame (and every event up to t) is in place
    if (frame.scroll && tree) this.#scrollState.set(isRoot ? 0 : tree[0], frame.scroll);
    for (const [id, w, h] of frame.sizes || []) this.#sizeState.set(id, [w, h]);

    // Re-attach user injected CSS at end of <head> so it always wins cascade
    if (isRoot) {
      for (const [id, css] of this.#injectedCss) {
        this.#mountInjectedStyle(id, css);
      }
    }
  }

  #applyDoctype(doc: Document, name: string): void {
    const safeName = (name || "html").replace(/[^a-zA-Z0-9_-]/g, "") || "html";
    const old = doc.doctype;
    try {
      if (old?.name.toLowerCase() === safeName.toLowerCase()) return;
      const dt = doc.implementation.createDocumentType(safeName, "", "");
      if (old) doc.replaceChild(dt, old);
      else doc.insertBefore(dt, doc.documentElement);
    } catch {
      // Ignore if environment disallows mutating doctype
    }
  }

  /** `<html>` and its `<head>`/`<body>` are the document's own: their ids and attributes are
   *  set on them, their children built into them. */
  #populateHtmlNode(
    doc: Document,
    head: HTMLHeadElement,
    body: HTMLElement,
    node: DomNode,
    isRoot: boolean,
    pendingFrames: PendingFrame[],
    adoptedMap: Map<number, StyleSheetRecord>,
  ): void {
    const html = doc.documentElement;
    const fill = (el: Element, [id, tag, attrs]: DomNode): void => {
      this.#registerNode(id, el);
      for (const [k, v] of Object.entries((attrs as Record<string, string> | undefined) || {})) {
        this.#setAttr(el, tag.toLowerCase(), k, v);
      }
    };
    fill(html, node);
    for (const child of (node[3] as DomNode[] | undefined) || []) {
      const cTag = child[1].toLowerCase();
      const part = cTag === "head" ? head : cTag === "body" ? body : null;
      if (part) fill(part, child);
      this.#buildInto(doc, part || html, part ? (child[3] as DomNode[] | undefined) : [child], undefined, isRoot, pendingFrames, adoptedMap);
    }
  }

  /** Builds `children` and appends them to `parent`. */
  #buildInto(
    doc: Document,
    parent: Node,
    children: DomNode[] | undefined,
    ns: "svg" | "math" | undefined,
    isRoot: boolean,
    pendingFrames: PendingFrame[],
    adoptedMap: Map<number, StyleSheetRecord>,
  ): void {
    for (const child of children || []) {
      const built = this.#buildNode(doc, child, ns, isRoot, pendingFrames, adoptedMap);
      if (built) parent.appendChild(built);
    }
  }

  /** A shadow root (`#s`) recorded on `el`, with its children and adopted sheets. An element
   *  that can't host one keeps the children itself. */
  #buildShadow(
    doc: Document,
    el: Element,
    n: DomNode,
    isRoot: boolean,
    pendingFrames: PendingFrame[],
    adoptedMap: Map<number, StyleSheetRecord>,
  ): void {
    const [sId, , , sheetIds, sChildren] = n as [number, "#s", "open" | "closed", number[]?, DomNode[]?];
    let target: ShadowRoot | Element = el;
    try {
      target = el.shadowRoot || el.attachShadow({ mode: "open" });
    } catch {
      // Not a valid shadow host
    }
    this.#registerNode(sId, target);
    this.#buildInto(doc, target, sChildren, undefined, isRoot, pendingFrames, adoptedMap);
    if (isShadowRoot(target)) {
      this.#shadows.add(target);
      this.#barsInto(target);
      if (sheetIds?.length) this.#applyAdoptedSheets(target, target, sheetIds, adoptedMap, isRoot);
    }
  }

  /** Nested `#f` documents, once their <iframe>s are connected. */
  #renderFrames(pendingFrames: PendingFrame[]): void {
    for (const { iframe, id, frame } of pendingFrames) {
      try {
        const subDoc = iframe.contentDocument;
        if (subDoc) {
          this.#frameDocs.set(id, subDoc);
          this.#renderFrameIntoDocument(subDoc, frame, false);
        }
      } catch {
        // Ignore inaccessible iframe
      }
    }
  }

  #buildNode(
    doc: Document,
    node: DomNode,
    parentNs: "svg" | "math" | undefined,
    isRoot: boolean,
    pendingFrames: PendingFrame[],
    adoptedMap: Map<number, StyleSheetRecord>,
  ): Node | null {
    const id = node[0];
    if (node[1] === "#d") {
      return null;
    }

    if (node[1] === "#t") {
      const txt = doc.createTextNode(node[2] as string);
      this.#registerNode(id, txt);
      return txt;
    }

    if (node[1] === "#c") {
      const cmt = doc.createComment(node[2] as string);
      this.#registerNode(id, cmt);
      return cmt;
    }

    if (node[1] === "#s" || node[1] === "#f") {
      // Handled by parent element builder
      return null;
    }

    const tag = node[1];

    if (isForbiddenNode(node)) {
      return null;
    }

    const [, , attrs, children, explicitNs] = node as [
      number,
      string,
      Record<string, string>?,
      DomNode[]?,
      ("svg" | "math")?,
    ];
    const lowerTag = tag.toLowerCase();

    // Determine effective namespace
    let ns: "svg" | "math" | undefined = explicitNs;
    if (!ns) {
      if (lowerTag === "svg") ns = "svg";
      else if (lowerTag === "math") ns = "math";
      else if (parentNs === "svg" && lowerTag !== "foreignobject") ns = "svg";
      else if (parentNs === "math") ns = "math";
    }

    let el: Element;
    try {
      if (ns === "svg") el = doc.createElementNS(SVG_NS, tag);
      else if (ns === "math") el = doc.createElementNS(MATH_NS, tag);
      // A <video> is an <img> in a replay: pixels are images, and a <video> in a document that
      // runs no script shows the engine's media controls (WebKit), which aren't page content.
      // Its recorded box styles come with it (`vstyle`, media.min.js); its id is the video's.
      else if (lowerTag === "video") (el = doc.createElement("img")).setAttribute("data-dc-video", "");
      else el = doc.createElement(tag);
    } catch {
      return null;
    }

    this.#registerNode(id, el);

    // Apply sanitized attributes
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (isForbiddenAttr(k)) continue;
        this.#setAttr(el, tag, k, v);
      }
    }

    // Force strict sandbox on any recorded <iframe>
    if (lowerTag === "iframe") {
      el.setAttribute("sandbox", SANDBOX_ATTR);
    }

    // Reconstruct <style> contents with CSS sanitizer
    if (lowerTag === "style") {
      const texts: Array<[number, string]> = [];
      for (const ch of children ?? []) if (ch[1] === "#t") texts.push([ch[0], ch[2] as string]);
      // The text children keep their recorded ids, so later `txt`/`add`/`rem` of the sheet text
      // (rules inserted at runtime, e.g. CSS-in-JS) apply at once, not at the next keyframe.
      this.#styleTexts.set(el, texts);
      for (const [tid] of texts) this.#styleOfText.set(tid, el);
      this.#setStyleText(el, texts);
      return el;
    }

    // Recurse children, handling #s (ShadowRoot) and #f (nested iframe document)
    if (children) {
      const childParentNs =
        lowerTag === "foreignobject" ? undefined : ns;
      for (const child of children) {
        if (child[1] === "#s") {
          this.#buildShadow(doc, el, child, isRoot, pendingFrames, adoptedMap);
        } else if (child[1] === "#f" && lowerTag === "iframe") {
          pendingFrames.push({
            iframe: el as HTMLIFrameElement,
            id,
            frame: child[2] as FrameSnapshot,
          });
        } else {
          this.#buildInto(doc, el, [child], childParentNs, isRoot, pendingFrames, adoptedMap);
        }
      }
    }

    return el;
  }

  #createSheetStyleEl(doc: Document, sheet: StyleSheetRecord): HTMLStyleElement {
    const el = doc.createElement("style");
    el.setAttribute("data-dc-sheet", String(sheet.id));
    if (sheet.media) el.setAttribute("media", sheet.media);
    this.#setSheetText(el, sheet.css);
    if (sheet.disabled) {
      el.setAttribute("data-dc-disabled", "1");
      if (el.sheet) el.sheet.disabled = true;
    }
    return el;
  }

  #applyAdoptedSheets(
    owner: Document | ShadowRoot,
    fallbackParent: Element | Document | ShadowRoot,
    sheetIds: number[],
    adoptedMap: Map<number, StyleSheetRecord>,
    isRoot: boolean,
  ): void {
    const doc = owner.nodeType === 9 ? (owner as Document) : (owner as ShadowRoot).ownerDocument;
    if (supportsAdoptedSheets(owner)) {
      const sheets: CSSStyleSheet[] = [];
      for (const sid of sheetIds) {
        const existing = this.#sheetMap.get(sid);
        if (isConstructedSheet(existing)) {
          sheets.push(existing);
          continue;
        }
        const rec = adoptedMap.get(sid);
        if (!rec) continue;
        const sheet = new (sheetCtor(doc)!)();
        if (isRoot) this.#keepSheet(sid, sheet, rec.css);
        else this.#setSheetText(sheet, rec.css);
        sheets.push(sheet);
      }
      owner.adoptedStyleSheets = sheets;
      if (isShadowRoot(owner)) this.#barsInto(owner);
      return;
    }

    // Fallback for environments without constructable stylesheets (e.g., jsdom)
    for (const sid of sheetIds) {
      const rec = adoptedMap.get(sid);
      const css = rec ? rec.css : this.#sheetCssText.get(sid);
      if (css === undefined) continue;
      const el = doc.createElement("style");
      el.setAttribute("data-dc-adopted", String(sid));
      if (isRoot) this.#keepSheet(sid, el, css);
      else this.#setSheetText(el, css);
      if (fallbackParent !== doc) {
        fallbackParent.appendChild(el);
      } else if (doc.head) {
        doc.head.appendChild(el);
      }
    }
  }

  #applyEvent(ev: DcastEvent, emit: boolean): void {
    const [ms, code, payload] = ev;
    switch (code) {
      case "mut":
        this.#nowMs = ms;
        this.#applyMut(payload as MutPayload);
        break;
      case "css":
        this.#applyCss(payload as CssPayload);
        break;
      case "inp":
        this.#applyInputState(payload as InpPayload);
        break;
      case "scr": {
        const s = payload as ScrPayload;
        // Re-inserted, so offsets apply in recorded order: when two ids are one scroller (the
        // window and its scrolling <html>), the latest recorded offset wins.
        this.#scrollState.delete(s.id);
        this.#scrollState.set(s.id, [s.x, s.y]);
        break;
      }
      case "ptr":
        this.#applyPtr(payload as PtrPayload, ms, emit);
        break;
      case "sel":
        this.#applySelection(payload as SelPayload);
        break;
      case "vp":
        this.#setViewport(payload as DcastViewport);
        break;
      // `can` and `tile` frames: media.min.js shows them (sync).
      case "nav":
      case "log":
      case "net":
      case "mark":
        if (emit && this.#emitEvent) this.#emitEvent(ev);
        break;
      case "kf":
        // Keyframes handled by seek() rebuild path
        break;
    }
  }

  #applyMut(m: MutPayload): void {
    const doc = this.getDoc();
    if (!doc) return;

    if (m.rem) {
      for (const id of m.rem) {
        const style = this.#styleOfText.get(id);
        if (style) {
          const texts = this.#styleTexts.get(style)!.filter((t) => t[0] !== id);
          this.#styleTexts.set(style, texts);
          this.#styleOfText.delete(id);
          this.#setStyleText(style, texts);
          continue;
        }
        const node = this.#nodeMap.get(id);
        if (node) {
          this.#unregisterSubtree(node);
          node.parentNode?.removeChild(node);
        }
      }
    }

    if (m.add) {
      const pendingFrames: PendingFrame[] = [];
      const emptyAdopted = new Map<number, StyleSheetRecord>();
      for (const entry of m.add) {
        const parent = this.#nodeMap.get(entry.p);
        // A document holds its doctype and one root element, which only keyframes set.
        if (!parent || parent.nodeType === 9) continue;
        const n = entry.n;

        if (n[1] === "#s" && parent.nodeType === 1) {
          this.#buildShadow(doc, parent as Element, n, true, pendingFrames, emptyAdopted);
          continue;
        }

        if (n[1] === "#f" && parent.nodeType === 1 && (parent as Element).tagName.toLowerCase() === "iframe") {
          pendingFrames.push({
            iframe: parent as HTMLIFrameElement,
            id: entry.p,
            frame: n[2] as FrameSnapshot,
          });
          continue;
        }

        // An add of a node id that already exists is a move: the live node (and any live
        // node of the added subtree) leaves its old place first, so nothing is ever duplicated.
        this.#detachExisting(n);

        const styleTexts = this.#styleTexts.get(parent as Element);
        if (styleTexts && n[1] === "#t") {
          // Text of a <style>: the element's text is the concatenation of its text children.
          const at = entry.prev == null ? 0 : styleTexts.findIndex((t) => t[0] === entry.prev) + 1;
          styleTexts.splice(at > 0 ? at : entry.prev == null ? 0 : styleTexts.length, 0, [n[0], n[2] as string]);
          this.#styleOfText.set(n[0], parent as Element);
          this.#setStyleText(parent as Element, styleTexts);
          continue;
        }

        const parentEl = parent.nodeType === 1 ? (parent as Element) : null;
        const pNs = parentEl?.namespaceURI === SVG_NS && parentEl.tagName.toLowerCase() !== "foreignobject"
          ? "svg"
          : parentEl?.namespaceURI === MATH_NS
            ? "math"
            : undefined;
        const built = this.#buildNode(parent.ownerDocument || doc, n, pNs, true, pendingFrames, emptyAdopted);
        if (!built) continue;

        // Protect CSP meta: never let mutations insert before it in <head>
        if (entry.prev === null) {
          const ref =
            parent === doc.head && doc.head.firstChild
              ? doc.head.firstChild.nextSibling
              : parent.firstChild;
          parent.insertBefore(built, ref);
        } else if (typeof entry.prev === "number") {
          const prevNode = this.#nodeMap.get(entry.prev);
          if (prevNode && prevNode.parentNode === parent) {
            parent.insertBefore(built, prevNode.nextSibling);
          } else {
            parent.appendChild(built);
          }
        } else {
          parent.appendChild(built);
        }
      }

      this.#renderFrames(pendingFrames);
    }

    if (m.txt) {
      for (const [id, text] of m.txt) {
        const style = this.#styleOfText.get(id);
        if (style) {
          const texts = this.#styleTexts.get(style)!;
          for (const t of texts) if (t[0] === id) t[1] = text;
          this.#setStyleText(style, texts);
          continue;
        }
        // (`<style>` text is handled above.)
        const node = this.#nodeMap.get(id);
        if (node) node.nodeValue = text;
      }
    }

    if (m.attr) {
      for (const [id, name, val] of m.attr) {
        const node = this.#nodeMap.get(id);
        if (!node || node.nodeType !== 1) continue;
        this.#touched.set(node, this.#nowMs);
        const el = node as Element;
        const tag = el.tagName.toLowerCase();
        const lowerName = name.toLowerCase();

        if (val === null) {
          if (tag === "iframe" && lowerName === "sandbox") continue;
          if (__LIVE__ && this.#tracker) this.#tracker.track(this.#tracker.key(el, name), () => {});
          el.removeAttribute(name);
          continue;
        }

        if (isForbiddenTag(tag) || isForbiddenAttr(lowerName)) continue;
        if (tag === "meta" && isForbiddenMeta({ [name]: val })) {
          this.#unregisterSubtree(el);
          el.remove();
          continue;
        }
        this.#setAttr(el, tag, name, val);
      }
    }

    if (m.top) {
      this.#applyTopLayer(m.top);
    }
    if (m.fonts) this.#setSheetText(this.#fontsEl!, m.fonts);

    for (const [id, wh] of m.size || []) this.#sizeState.set(id, wh);
  }

  #applyCss(c: CssPayload): void {
    const doc = this.getDoc();
    if (!doc) return;

    if (c.op === "add" && c.sheetId !== undefined) {
      const el = doc.createElement("style");
      el.setAttribute("data-dc-sheet", String(c.sheetId));
      this.#keepSheet(c.sheetId, el, c.css || "");
      doc.head?.appendChild(el);
      // Keep injected CSS last
      for (const inj of this.#injectedStyleEls.values()) doc.head?.appendChild(inj);
      return;
    }

    if (c.op === "replace" && c.sheetId !== undefined) {
      const target = this.#sheetMap.get(c.sheetId);
      this.#sheetCssText.set(c.sheetId, target ? this.#setSheetText(target, c.css || "") : "");
      return;
    }

    if (c.op === "insert" && c.sheetId !== undefined && c.rule) {
      const target = this.#sheetMap.get(c.sheetId);
      const cleanRule = target ? this.#ruleCss(target, c.rule) : "";
      const live = liveSheet(target);
      if (live) {
        if (__LIVE__ && target) this.#tracker?.edited(target);
        try {
          live.insertRule(cleanRule, c.idx ?? live.cssRules.length);
        } catch {
          // Ignore invalid rule
        }
      } else if (target) {
        const prev = this.#sheetCssText.get(c.sheetId) || "";
        const next = prev ? `${prev}\n${cleanRule}` : cleanRule;
        this.#sheetCssText.set(c.sheetId, next);
        (target as HTMLStyleElement).textContent = next;
      }
      return;
    }

    if (c.op === "delete" && c.sheetId !== undefined && c.idx !== undefined) {
      const target = this.#sheetMap.get(c.sheetId);
      const live = liveSheet(target);
      if (live) {
        if (__LIVE__ && target) this.#tracker?.edited(target);
        try {
          live.deleteRule(c.idx);
        } catch {
          // Ignore out-of-range
        }
      }
      return;
    }

    if (c.op === "adopted" && c.sheetIds) {
      const ownerNode = c.ownerId ? this.#nodeMap.get(c.ownerId) : doc;
      if (ownerNode === doc || isShadowRoot(ownerNode)) {
        const target = ownerNode as Document | ShadowRoot;
        this.#applyAdoptedSheets(target, target, c.sheetIds, new Map(), true);
      }
    }
  }

  #applyInputState(inp: InputState | InpPayload): void {
    const node = this.#nodeMap.get(inp.id);
    if (!node || node.nodeType !== 1) return;
    const el = node as HTMLInputElement & HTMLSelectElement & HTMLTextAreaElement;
    if (inp.val !== undefined) el.value = inp.val;
    if (inp.chk !== undefined) el.checked = inp.chk;
    if (inp.sel !== undefined) el.selectedIndex = inp.sel;
  }

  #applyTopLayer(next: TopLayerState[]): void {
    const nextIds = new Set(next.map((t) => t.id));
    for (const oldId of this.#topLayerIds) {
      if (!nextIds.has(oldId)) {
        const el = this.#nodeMap.get(oldId) as (HTMLDialogElement & { hidePopover?: () => void }) | undefined;
        if (!el) continue;
        // Leave the top layer, then keep the recorded `open` attribute (a non-modal show()).
        // close() needs `open`, and removing the attribute alone leaves a modal in the top layer.
        const wasOpen = el.hasAttribute("open");
        try {
          if (el.matches(":modal")) {
            el.setAttribute("open", "");
            el.close();
          }
        } catch {
          // No dialog/:modal support
        }
        if (wasOpen) el.setAttribute("open", "");
        else el.removeAttribute("open");
        try {
          el.hidePopover?.();
        } catch {
          // Not a showing popover
        }
      }
    }
    for (const item of next) {
      const el = this.#nodeMap.get(item.id) as (HTMLDialogElement & { showPopover?: () => void }) | undefined;
      if (!el) continue;
      if (item.kind === "dialog-modal") {
        try {
          if (typeof el.showModal === "function") {
            // Captured DOM carries open="" (set by showModal), which would leave it non-modal.
            if (el.open && !el.matches(":modal")) el.removeAttribute("open");
            if (!el.open) el.showModal();
          } else {
            el.setAttribute("open", "");
          }
        } catch {
          el.setAttribute("open", "");
        }
      } else {
        try {
          el.showPopover?.();
        } catch {
          // Already showing
        }
      }
    }
    this.#topLayerIds = nextIds;
  }

  /**
   * Sets every scroller to its recorded offset at the current time. Offsets are state: applied
   * after all DOM changes up to t (an offset set before later mutations would be laid out against
   * the wrong content) and instantly (author `scroll-behavior: smooth` would lag behind the
   * recording). Playback and seek reach the same offsets at the same t.
   */
  #applyState(): void {
    // A `content-visibility: auto` element has its recorded box (border box, from the engine).
    // Live, its size depends on whether it was rendered, and on what it last rendered at: state
    // the replay neither shares (a seek never rendered it) nor should depend on (whether the
    // replay is on screen decides what renders). So the box is set, not left to rendering.
    for (const [id, wh] of this.#sizeState) {
      const el = this.#nodeMap.get(id) as HTMLElement | undefined;
      const cs = el?.style && el.ownerDocument.defaultView?.getComputedStyle(el);
      if (!cs) continue;
      for (const [i, d, a, b] of [[0, "width", "left", "right"], [1, "height", "top", "bottom"]] as const) {
        const edge = cs.boxSizing[0] === "b" ? [] : [`padding-${a}`, `padding-${b}`, `border-${a}-width`, `border-${b}-width`];
        const v = wh ? `${Math.max(0, edge.reduce((n, p) => n - parseFloat(cs.getPropertyValue(p)), wh[i]))}px` : "";
        // Setting "" removes it (the element is no longer recorded as content-visibility: auto).
        if (el.style.getPropertyValue(d) !== v) el.style.setProperty(d, v, "important");
      }
    }
    for (const [id, [x, y]] of this.#scrollState) {
      const n = id === 0 ? this.getDoc() : this.#nodeMap.get(id);
      const el = (n?.nodeType === 9 ? (n as Document).scrollingElement : n) as Element | null | undefined;
      // Setting the offset it already has is a no-op. (No layout, no scrollTo: jsdom.)
      if (el && !(__LIVE__ && this.held?.has(el))) el.scrollTo?.({ left: x, top: y, behavior: "instant" });
    }
  }

  #applyPtr(p: PtrPayload, ms: number, emit: boolean): void {
    const c = this.#cursorState;
    c.x = p.x;
    c.y = p.y;
    if (p.id !== undefined) c.targetId = p.id;
    if (p.sel !== undefined) c.selector = p.sel;
    if (p.label !== undefined) c.label = p.label;

    c.clicking = p.k === "c";
    if (p.k === "d" || p.k === "u") {
      c.down = p.k === "d";
      this.#setPointerState(p, true);
    } else if (c.clicking && emit) this.#emitEvent?.([ms, "ptr", p]);

    if (p.hover) this.#setPointerState(p, false);
    if (p.focus !== undefined) this.#setFocus(p);
  }

  /** The recorded pressed element (`k` "d"/"u") or hover chain of `p`. In live control the viewer's
   *  own pointer shows them. */
  #setPointerState(p: PtrPayload, active: boolean): void {
    if (__LIVE__ && this.#localPointer) return;
    if (!active) this.#setState("hover", p.hover!.map((id) => this.#nodeMap.get(id) as Element).filter((n) => n?.nodeType === 1));
    else this.#setState("active", this.#chain(p.k === "d" ? p.id : null));
  }

  /** Focus is state: `focus` names the focused element (0 = the document: none); a ptr without it
   *  leaves the focus as it is. */
  #setFocus(p: PtrPayload): void {
    const chain = this.#chain(p.focus);
    this.#setState("focus", chain.slice(0, 1));
    this.#setState("focus-visible", p.fv ? chain.slice(0, 1) : []);
    this.#setState("focus-within", chain);
  }

  /** After a rebuild from keyframe `kfIdx`, the interaction state as of it (focus, hover chain,
   *  pressed element): the last statement of each before it in its document, as playback has it,
   *  whether or not the recording re-states it there. */
  #restoreState(kfIdx: number): void {
    const events = this.#dcast.events;
    const epoch = (events[kfIdx][2] as { epoch: number }).epoch;
    let f, h, a: PtrPayload | undefined;
    for (let i = kfIdx; i-- && !(f && h && a); ) {
      const [, code, p] = events[i] as [number, string, PtrPayload];
      if (p.epoch !== epoch && code === "kf") break;
      if (p.epoch !== epoch || code !== "ptr") continue;
      if (p.focus !== undefined) f ||= p;
      if (p.hover) h ||= p;
      if (p.k === "d" || p.k === "u") a ||= p;
    }
    if (f) this.#setFocus(f);
    if (h) this.#setPointerState(h, false);
    if (a) this.#setPointerState(a, true);
  }

  /** The element and its flat-tree ancestors (`:hover`, `:active` and `:focus-within` match the whole chain). */
  #chain(id: number | null | undefined, n: Node | undefined | null = id == null ? null : this.#nodeMap.get(id)): Element[] {
    const out: Element[] = [];
    while (n) {
      if (n.nodeType === 1) out.push(n as Element);
      n = n.parentNode || (n as ShadowRoot).host;
    }
    return out;
  }

  /** Recorded interaction state as tokens of `data-dc-s`, an attribute the recording never writes
   *  (so a recorded `class` write keeps it); the player maps `:hover` etc. onto it (sanitize.ts). */
  #setState(token: string, els: Element[]): void {
    const set = (el: Element, on: boolean): void => {
      const t = new Set((el.getAttribute("data-dc-s") || "").split(" "));
      t[on ? "add" : "delete"](token);
      t.delete("");
      el.setAttribute("data-dc-s", [...t].join(" "));
    };
    for (const el of this.#stateEls.get(token) || []) set(el, false);
    for (const el of els) set(el, true);
    this.#stateEls.set(token, els);
  }

  #applySelection(sel: SelPayload): void {
    // The viewer's own selection is shown in live control; the recorded one would steal it.
    if (__LIVE__ && this.#localPointer) return;
    const doc = this.getDoc();
    if (!doc) return;
    const anchor = this.#nodeMap.get(sel.aId);
    const focus = this.#nodeMap.get(sel.fId);
    if (!anchor || !focus) return;
    try {
      doc.getSelection()!.setBaseAndExtent(anchor, sel.aOff, focus, sel.fOff);
    } catch {
      // Ignore invalid offsets
    }
  }

  /** Capture-phase guard on every replay document (see renderFrameIntoDocument). */
  #onClick = (e: Event): void => {
    e.preventDefault();
    for (const t of e.composedPath()) {
      const a = t as Element;
      let href = a.nodeType === 1 && (a.localName === "a" || a.localName === "area")
        ? a.getAttribute("href") ?? a.getAttribute("xlink:href")
        : null;
      if (href !== null) {
        try {
          href = new URL(href, this.#docUrl.get(a.ownerDocument) || undefined).href;
        } catch {
          // Keep the recorded value
        }
        this.#linkClicked?.(href, this.#nodeToId.get(a), this.getCurrentMs());
        return;
      }
    }
  };

  #setViewport(vp: DcastViewport): void {
    this.#viewport = { ...vp };
    this.iframe.style.width = `${vp.w}px`;
    this.iframe.style.height = `${vp.h}px`;
    this.#vpChanged?.(this.#viewport);
  }

  /**
   * Every animation in the replay that still applies, finished ones included: getAnimations()
   * drops an animation once it has finished, and a playback frame can run one past its end
   * before the player times it (the last frame of playUntil() stops short of the frame's clock),
   * so only this set can bring it back for an earlier time. One whose style no longer applies is
   * cancelled ("idle") and dropped. A document's getAnimations() has none of its frames' or
   * shadow trees': each is asked itself (or theirs would run on the viewer's clock).
   */
  animations(): Animation[] {
    try {
      for (const r of [this.getDoc()!, ...this.#frameDocs.values(), ...this.#shadows]) for (const a of r.getAnimations()) this.#anims.add(a);
    } catch {
      return []; // (No document yet, or no getAnimations: jsdom.)
    }
    for (const a of this.#anims) if (a.playState === "idle" || !(a.effect as KeyframeEffect | null)?.target?.isConnected) this.#anims.delete(a);
    return [...this.#anims];
  }

  #scrubAnimations(ms: number): void {
    for (const anim of this.animations()) {
      const target = (anim.effect as KeyframeEffect).target!;
      // From when its element last changed on the timeline (added, or its or an ancestor's
      // attributes), or the keyframe that built it: the same on every path, never when this replay
      // saw it first. One the page paused itself (`animation-play-state`) stays as it is. Recorded
      // animations are then timed from their engine record (`anims`, media.min.js).
      // The player freezes with pause(), not a zero rate: one in its delay (before phase) at a
      // zero rate is not current, so getAnimations() would drop it and no later seek could time it.
      // Only an animation on the document timeline has a time: a scroll- or view-driven one
      // (`animation-timeline: scroll()/view()`) follows the scroll state, so it is left alone.
      // A CSS transition is the live viewer's own pointer state running (files have none): not timed.
      if (anim.timeline !== target.ownerDocument.timeline || (__LIVE__ && "transitionProperty" in anim) || (anim.playState === "paused" && !this.#frozen.has(anim))) continue;
      let start = 0;
      for (let n: Node | null = target; n; n = n.parentNode || (n as ShadowRoot).host) start = Math.max(start, this.#touched.get(n) ?? 0);
      try {
        this.#frozen.add(anim);
        if (this.#playing) {
          anim.playbackRate = this.#rate;
          anim.play();
        } else anim.pause();
        anim.currentTime = Math.max(0, ms - start);
      } catch (e) {
        console.debug("domcast: animation not timed", e);
      }
    }
  }

  #initAudio(): void {
    if (this.#audioInitialized) return;
    this.#audioInitialized = true;
    const tracks = this.#dcast.audio;
    if (!tracks || tracks.length === 0 || typeof Audio === "undefined") return;
    for (const track of tracks) {
      const url = this.#assetUrls.get(track.asset);
      if (!url) continue;
      try {
        const el = new Audio(url);
        el.preload = "auto";
        el.volume = Math.max(0, Math.min(1, track.gain ?? 1));
        el.muted = this.#muted;
        this.#audioEntries.push({ el, track });
      } catch {
        // Ignore unsupported audio environment
      }
    }
  }

  #syncTracks(ms: number): void {
    if (!this.#dcast.audio || this.#dcast.audio.length === 0) return;
    this.#initAudio();
    for (const { el, track } of this.#audioEntries) {
      const trackLocalSec = (ms - track.startMs + (track.offsetMs ?? 0)) / 1000;
      const inRange = ms >= track.startMs;
      try {
        el.playbackRate = this.#rate;
        if (!inRange) {
          if (!el.paused) el.pause();
          el.currentTime = Math.max(0, (track.offsetMs ?? 0) / 1000);
          continue;
        }
        if (Math.abs(el.currentTime - trackLocalSec) > 0.15) {
          el.currentTime = Math.max(0, trackLocalSec);
        }
        if (this.#playing && !this.#muted) {
          if (el.paused) {
            el.play()?.catch(() => {
              // Ignore autoplay restriction rejections
            });
          }
        } else if (!el.paused) {
          el.pause();
        }
      } catch {
        // Ignore audio seek errors before metadata loads
      }
    }
  }

  /** A document is shown once its layout is the page's, as in a browser: its stylesheets are
   *  here (render-blocking) and its fonts loaded (text in a fallback font reflows, and clicks
   *  land elsewhere). Every face is loaded explicitly (a hidden document lays out nothing);
   *  the recording only has bytes for the faces in use, others fail at once. The gate ends
   *  when every load settles; bytes still on the way (a live stream) hold it. Files have
   *  every byte: the loads settle at once. */
  gate(): void {
    const d = this.getDoc();
    let hold = __LIVE__ && !!d && !!this.#tracker?.holds(d);
    if (!hold && d?.fonts && this.#gateFor !== d) {
      hold = true;
      const load = (this.#gateLoad ??= Promise.allSettled([...d.fonts].map((f) => f.load())).then(() => {
        if (this.#gateLoad === load) {
          this.#gateLoad = undefined;
          this.#gateFor = d;
          this.gate();
        }
      }));
    }
    this.gated = hold;
    if (!hold && this.onScreen !== this.iframe) {
      this.onScreen.remove();
      (this.onScreen = this.iframe).style.visibility = "";
    }
  }

  /** The scrollbar rules reach into shadow trees too (a document's rules do not). */
  #barsInto(root: ShadowRoot): void {
    const doc = root.ownerDocument;
    const C = this.#bars && sheetCtor(doc);
    if (!C) return;
    let s = this.#barSheets.get(doc);
    if (!s) this.#barSheets.set(doc, (s = new C()));
    if (s.cssRules.length === 0) s.replaceSync(this.#bars);
    if (!root.adoptedStyleSheets.includes(s)) root.adoptedStyleSheets = [...root.adoptedStyleSheets, s];
  }

  // ---- Writes that use assets ------------------------------------------------------------
  // A file has every asset up front. A live stream's may land after the state that uses them:
  // its `tracker` records such writes and does them again on arrival (see live-assets.ts).

  #track(target: object, write: () => void, again?: () => void, sheet?: object): void {
    if (__LIVE__ && this.#tracker) this.#tracker.track(target, write, again, sheet);
    else write();
  }

  /** A rule inserted into `sheet` (its late urls are swapped in place when they land). */
  #ruleCss(sheet: object, rule: string): string {
    let out = "";
    this.#track({}, () => (out = sanitizeCss(rule, this.#resolveUrl)), undefined, sheet);
    return out;
  }

  /** The text of a recorded stylesheet value, sanitized: inline text, or a `text/css` asset's
   *  (undefined until it lands: the text shown stays, a style never goes blank in between). */
  #cssOf(v: string): string | undefined {
    const h = sheetTextRef(v);
    if (h === null) return sanitizeCss(v, this.#resolveUrl);
    const text = this.#cssTexts.get(h);
    if (text !== undefined) return sanitizeCss(text, this.#resolveUrl);
    if (__LIVE__) this.#tracker?.miss(h, true);
  }

  /** A top-document sheet by its id, with its text set from its recorded value. */
  #keepSheet(id: number, sheet: CSSStyleSheet | HTMLStyleElement, v: string): void {
    this.#sheetMap.set(id, sheet);
    this.#sheetCssText.set(id, this.#setSheetText(sheet, v));
  }

  /** Sets a stylesheet's text from its recorded value; returns the CSS applied. */
  #setSheetText(target: HTMLStyleElement | CSSStyleSheet, v: string): string {
    let out = "";
    this.#track(target, () => {
      const c = this.#cssOf(v);
      if (c === undefined && (isConstructedSheet(target) ? target.cssRules.length : target.textContent)) return;
      out = c ?? "";
      if (isConstructedSheet(target)) target.replaceSync(out);
      else target.textContent = out;
    }, () => this.#setSheetText(target, v), target);
    return out;
  }

  /** A `<style>` element's text: its text children's values (inline or `text/css` assets). */
  #setStyleText(el: Element, texts: Array<[number, string]>): void {
    const vals = texts.map((t) => t[1]);
    this.#track(el, () => {
      const css = vals.map((v) => this.#cssOf(v));
      if (!css.includes(undefined) || !el.textContent) el.textContent = css.join("");
    });
  }

  #setAttr(el: Element, tag: string, name: string, v: string): void {
    const write = (): void => setElementAttr(el, tag, name, v, this.#resolveUrl);
    if (__LIVE__ && this.#tracker && v.includes("dcast://a/")) this.#track(this.#tracker.key(el, name), write);
    else write();
  }

  #registerNode(id: number, node: Node): void {
    this.#touched.set(node, this.#nowMs);
    this.#nodeMap.set(id, node);
    this.#nodeToId.set(node, id);
  }

  #detachExisting(n: DomNode): void {
    const stack: DomNode[] = [n];
    while (stack.length > 0) {
      const cur = stack.pop()!;
      const live = this.#nodeMap.get(cur[0]);
      if (live && live.nodeType !== 11) {
        this.#unregisterSubtree(live);
        live.parentNode?.removeChild(live);
      }
      if (cur[1] === "#s") {
        const kids = (cur as [number, "#s", string, number[]?, DomNode[]?])[4];
        if (kids) stack.push(...kids);
      } else if (cur[1] !== "#t" && cur[1] !== "#c" && cur[1] !== "#d" && cur[1] !== "#f") {
        const kids = (cur as [number, string, Record<string, string>?, DomNode[]?])[3];
        if (kids) stack.push(...kids);
      }
    }
  }

  #unregisterSubtree(node: Node): void {
    const id = this.#nodeToId.get(node);
    if (id !== undefined) {
      this.#nodeMap.delete(id);
      this.#topLayerIds.delete(id);
    }
    if (node.nodeType === 1) {
      const sr = (node as HTMLElement).shadowRoot;
      if (sr) this.#unregisterSubtree(sr);
    }
    let ch = node.firstChild;
    while (ch) {
      const next = ch.nextSibling;
      this.#unregisterSubtree(ch);
      ch = next;
    }
  }
}
