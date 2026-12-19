import {
  CSP_POLICY,
  SANDBOX_ATTR,
  isForbiddenAttr,
  isForbiddenMeta,
  isForbiddenNode,
  isForbiddenTag,
  sanitizeAttrValue,
  sanitizeCss,
  sheetTextRef,
} from "./sanitize";
import type {
  AssetTracker,
  AudioTrack,
  CanPayload,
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

/** Realm-safe ShadowRoot check: replay nodes live in the iframe's realm, so `instanceof
 *  ShadowRoot` (the host page's constructor) is always false for them. */
/** Player base style: recorded color scheme, copy-mode selection and, when the recorded
 *  layout had no scrollbar gutter (overlay/hidden scrollbars), no replay scrollbars either so
 *  the layout width matches. */
type Bars = FrameSnapshot["scrollbars"];
const HIDDEN_BARS = `*,*::before,*::after{scrollbar-width:none!important;}::-webkit-scrollbar{display:none!important;}`;

/** Scrollbars as the recorded browser drew them, on every scroller (a scrollbar narrows its
 *  scroller's content and moves everything in it, so clicks would land elsewhere). */
function barsCss(bars: Bars, scrollbar: number | undefined): string {
  // Hidden by the browser (headless Chrome): none, whatever the page's scrollbar styles.
  if (bars === "hidden" || (bars === undefined && scrollbar === 0)) return HIDDEN_BARS;
  // Overlay: no room taken unless the page styles them (its rules win over these). A classic
  // gutter: N px likewise. (Chromium and WebKit; Firefox cannot set a pixel width.)
  const w = bars === "overlay" ? 0 : bars?.gutter;
  return w === undefined ? "" : `:where(*)::-webkit-scrollbar{width:${w}px;height:${w}px;}`;
}

function baseCss(scheme: string, select: string, bars: string): string {
  return (
    `:root{color-scheme:${scheme};scrollbar-gutter:stable;}` +
    `html,body{user-select:${select};-webkit-user-select:${select};}` +
    bars
  );
}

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

  const val = sanitizeAttrValue(tag, name, rawValue, resolveUrl);
  if (val === null) return;

  try {
    if (lowerName === "xlink:href") {
      el.setAttributeNS(XLINK_NS, name, val);
    } else {
      el.setAttribute(name, val);
    }
  } catch {
    // Ignore rare invalid XML attribute names in recorded markup
  }
}

export class DcastRenderer {
  #bars = "";
  readonly iframe: HTMLIFrameElement;
  readonly #dcast: DcastDocument;
  readonly #assetUrls: Map<string, string>;
  readonly #resolveUrl: (u: string) => string;
  readonly #kfIndices: number[] = [];
  #indexed = 0;
  readonly #onViewportChange?: (vp: DcastViewport) => void;
  readonly #onEmitEvent?: (ev: DcastEvent) => void;

  #copyMode: boolean;
  #localPointer: boolean;
  #syncAnimations: boolean;
  #muted: boolean;
  #playing = false;
  #rate = 1;

  #nodeMap = new Map<number, Node>();
  #nodeToId = new WeakMap<Node, number>();
  #frameDocs = new Map<number, Document>();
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
  readonly #tracker?: AssetTracker;
  #topLayerIds = new Set<number>();
  #canvasOverlays = new Map<number, HTMLImageElement>();

  #hoverIds = new Set<number>();
  #focusId: number | null = null;
  #activeId: number | null = null;

  #injectedSeq = 0;
  #injectedCss = new Map<number, string>();
  #injectedStyleEls = new Map<number, HTMLStyleElement>();

  #animStartMs = new WeakMap<Animation, number>();
  #audioEntries: AudioEntry[] = [];
  #audioInitialized = false;

  #currentKfIdx = -1;
  #currentEventIdx = 0;
  #currentMs = -1;
  #viewport: DcastViewport;
  #colorScheme: "light" | "dark";
  #baseStyleEl: HTMLStyleElement | null = null;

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
    this.#localPointer = opts.localPointer ?? false;
    this.#syncAnimations = opts.syncAnimations;
    this.#muted = opts.muted ?? false;
    this.#onViewportChange = opts.onViewportChange;
    this.#onEmitEvent = opts.onEmitEvent;
    this.#cssTexts = opts.cssTexts ?? new Map();
    this.#tracker = opts.tracker;
    this.#resolveUrl = (u: string) => {
      const t = u.trim();
      if (!t.startsWith("dcast://a/")) return u;
      const hash = t.slice(10);
      const url = this.#assetUrls.get(hash);
      if (url !== undefined) return url;
      this.#tracker?.miss(hash);
      return t;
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
    s.border = "0";
    s.display = "block";
    s.position = "absolute";
    s.top = "0";
    s.left = "0";
    s.margin = "0";
    s.padding = "0";
    s.transformOrigin = "0 0";
    s.width = `${this.#viewport.w}px`;
    s.height = `${this.#viewport.h}px`;
    s.background = this.#colorScheme === "dark" ? "#0d1117" : "#fff";
    s.pointerEvents = this.#copyMode || this.#localPointer ? "auto" : "none";

    stageEl.appendChild(iframe);
    this.iframe = iframe;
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

  byId(id: number): Node | null {
    return this.#nodeMap.get(id) ?? null;
  }

  idOf(node: Node): number | null {
    return this.#nodeToId.get(node) ?? null;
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
    // Pierce open ShadowRoots reconstructed during replay
    const searchRoot = (root: ParentNode): Element | null => {
      const children = root.children;
      if (!children) return null;
      for (let i = 0; i < children.length; i++) {
        const el = children[i] as Element & { shadowRoot?: ShadowRoot | null };
        if (el.shadowRoot) {
          try {
            const hit = el.shadowRoot.querySelector(selector);
            if (hit) return hit;
          } catch {
            return null;
          }
          const nested = searchRoot(el.shadowRoot);
          if (nested) return nested;
        }
        const deep = searchRoot(el);
        if (deep) return deep;
      }
      return null;
    };
    return doc.documentElement ? searchRoot(doc.documentElement) : null;
  }

  setCopyMode(enabled: boolean): void {
    this.#copyMode = enabled;
    this.iframe.style.pointerEvents = enabled || this.#localPointer ? "auto" : "none";
    this.iframe.setAttribute("tabindex", enabled ? "0" : "-1");
    this.#updateBaseStyle();
  }

  setMuted(muted: boolean): void {
    this.#muted = muted;
    for (const entry of this.#audioEntries) {
      entry.el.muted = muted;
    }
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
        this.#applyKeyframe(kfEvent[2].frame);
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

    this.#currentMs = ms;

    if (this.#syncAnimations) {
      this.#scrubAnimations(ms);
    }
    this.#syncAudio(ms);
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
    this.#nodeMap.clear();
    this.#frameDocs.clear();
    this.#sheetMap.clear();
    this.#sheetCssText.clear();
    this.#injectedStyleEls.clear();
    this.#injectedCss.clear();
    this.#canvasOverlays.clear();
    this.iframe.remove();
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
    const existing = head.querySelector('meta[http-equiv="Content-Security-Policy"]');
    if (existing) existing.remove();
    const csp = doc.createElement("meta");
    csp.setAttribute("http-equiv", "Content-Security-Policy");
    csp.setAttribute("content", CSP_POLICY);
    head.insertBefore(csp, head.firstChild);
    return head;
  }

  #updateBaseStyle(): void {
    if (!this.#baseStyleEl) return;
    const select = this.#copyMode ? "text" : this.#localPointer ? "auto" : "none";
    this.#baseStyleEl.textContent = baseCss(this.#colorScheme, select, this.#bars);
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
    this.#sheetMap.clear();
    this.#sheetCssText.clear();
    this.#barSheets = new WeakMap();
    this.#styleTexts.clear();
    this.#styleOfText.clear();
    this.#tracker?.reset();
    this.#topLayerIds.clear();
    this.#canvasOverlays.clear();
    this.#hoverIds.clear();
    this.#focusId = null;
    this.#activeId = null;
    this.#injectedStyleEls.clear();
  }

  #applyKeyframe(frame: FrameSnapshot): void {
    const doc = this.getDoc();
    if (!doc) return;
    this.#renderFrameIntoDocument(doc, frame, true);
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

    const head = this.#ensureSafeHead(doc);
    let body = doc.body;
    if (!body) {
      body = doc.createElement("body");
      doc.documentElement.appendChild(body);
    }

    // Clear previous document children except CSP meta
    while (head.firstChild) head.firstChild.remove();
    while (body.firstChild) body.firstChild.remove();

    // Remove previous attributes on html/head/body
    for (const target of [doc.documentElement, head, body]) {
      while (target.attributes.length > 0) {
        target.removeAttribute(target.attributes[0].name);
      }
    }

    // Re-insert hard CSP meta FIRST
    const csp = doc.createElement("meta");
    csp.setAttribute("http-equiv", "Content-Security-Policy");
    csp.setAttribute("content", CSP_POLICY);
    head.appendChild(csp);

    // Base style locks color-scheme, scrollbar gutter, and copy-mode user-select
    const baseStyle = doc.createElement("style");
    baseStyle.setAttribute("data-dc-base", "");
    const scheme = frame.colorScheme || this.#colorScheme;
    const select = isRoot && this.#copyMode ? "text" : isRoot && this.#localPointer ? "auto" : "none";
    const bars = barsCss(frame.scrollbars, frame.scrollbar);
    if (isRoot) this.#bars = bars;
    baseStyle.textContent = baseCss(scheme, select, bars);
    head.appendChild(baseStyle);
    if (isRoot) this.#baseStyleEl = baseStyle;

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
      if (isRoot) this.#registerNode(rootTree[0], doc);
      const children = (rootTree[3] as DomNode[] | undefined) || [];
      for (const child of children) {
        if (child[1] === "#d") {
          this.#applyDoctype(doc, child[2] as string);
          if (isRoot) this.#registerNode(child[0], doc.doctype || doc);
        } else if (child[1].toLowerCase() === "html") {
          this.#populateHtmlNode(doc, head, body, child, isRoot, pendingFrames, adoptedMap);
        } else {
          const built = this.#buildNode(doc, child, undefined, isRoot, pendingFrames, adoptedMap);
          if (built) body.appendChild(built);
        }
      }
    } else if (rootTree) {
      const built = this.#buildNode(doc, rootTree, undefined, isRoot, pendingFrames, adoptedMap);
      if (built) body.appendChild(built);
    }

    // The recorded color scheme, ahead of the page's own color-scheme meta (the first wins);
    // the CSP meta stays the head's first child.
    const docHead = doc.head || head;
    docHead.querySelector("meta[data-dc-scheme]")?.remove();
    const schemeMeta = doc.createElement("meta");
    schemeMeta.setAttribute("name", "color-scheme");
    schemeMeta.setAttribute("content", frame.colorScheme || this.#colorScheme);
    schemeMeta.setAttribute("data-dc-scheme", "");
    const cspMeta = docHead.querySelector('meta[http-equiv="Content-Security-Policy"]');
    docHead.insertBefore(schemeMeta, cspMeta ? cspMeta.nextSibling : docHead.firstChild);

    // Apply document-level adoptedStyleSheets in exact order
    // Absent = the document adopts nothing (shadow roots list their own adopted sheets).
    const docAdoptedIds = frame.adoptedSheets || [];
    this.#applyAdoptedSheets(doc, head, docAdoptedIds, adoptedMap, isRoot);

    // Also store adopted sheets that weren't referenced yet into sheetMap
    if (isRoot) {
      for (const [sid, rec] of adoptedMap) {
        if (!this.#sheetMap.has(sid)) {
          if (supportsAdoptedSheets(doc)) {
            const sheet = new (sheetCtor(doc)!)();
            const clean = this.#setSheetText(sheet, rec.css);
            this.#sheetMap.set(sid, sheet);
            this.#sheetCssText.set(sid, clean);
          } else {
            const el = doc.createElement("style");
            el.setAttribute("data-dc-adopted", String(sid));
            const clean = this.#setSheetText(el, rec.css);
            this.#sheetMap.set(sid, el);
            this.#sheetCssText.set(sid, clean);
          }
        }
      }
    }

    // Populate deferred nested #f iframes now that they are connected
    for (const pf of pendingFrames) {
      try {
        const subDoc = pf.iframe.contentDocument;
        if (subDoc) {
          this.#frameDocs.set(pf.id, subDoc);
          this.#renderFrameIntoDocument(subDoc, pf.frame, false);
        }
      } catch {
        // Ignore inaccessible iframe
      }
    }

    // Restore live form input states
    if (isRoot && frame.inputs) {
      for (const inp of frame.inputs) {
        this.#applyInputState(inp);
      }
    }

    // Restore top-layer dialogs/popovers
    if (isRoot && frame.topLayer) {
      this.#applyTopLayer(frame.topLayer);
    }

    // Restore scroll position
    if (frame.scroll) {
      this.#applyScroll(doc, frame.scroll[0], frame.scroll[1]);
    }

    // Re-attach user injected CSS at end of <head> so it always wins cascade
    if (isRoot) {
      for (const [id, css] of this.#injectedCss) {
        this.#mountInjectedStyle(id, css);
      }
    }
  }

  #applyDoctype(doc: Document, name: string): void {
    const safeName = (name || "html").replace(/[^a-zA-Z0-9_-]/g, "") || "html";
    try {
      if (doc.doctype) {
        if (doc.doctype.name.toLowerCase() === safeName.toLowerCase()) return;
        const dt = doc.implementation.createDocumentType(safeName, "", "");
        doc.replaceChild(dt, doc.doctype);
      } else {
        const dt = doc.implementation.createDocumentType(safeName, "", "");
        doc.insertBefore(dt, doc.documentElement);
      }
    } catch {
      // Ignore if environment disallows mutating doctype
    }
  }

  #populateHtmlNode(
    doc: Document,
    head: HTMLHeadElement,
    body: HTMLElement,
    node: DomNode,
    isRoot: boolean,
    pendingFrames: PendingFrame[],
    adoptedMap: Map<number, StyleSheetRecord>,
  ): void {
    const [id, , rawAttrs, rawChildren] = node as [
      number,
      string,
      Record<string, string>?,
      DomNode[]?,
    ];
    if (isRoot) this.#registerNode(id, doc.documentElement);
    if (rawAttrs) {
      for (const [k, v] of Object.entries(rawAttrs)) {
        this.#setAttr(doc.documentElement, "html", k, v);
      }
    }
    if (!rawChildren) return;
    for (const child of rawChildren) {
      const cTag = child[1].toLowerCase();
      if (cTag === "head") {
        const [hid, , hAttrs, hChildren] = child as [
          number,
          string,
          Record<string, string>?,
          DomNode[]?,
        ];
        if (isRoot) this.#registerNode(hid, head);
        if (hAttrs) {
          for (const [k, v] of Object.entries(hAttrs)) {
            this.#setAttr(head, "head", k, v);
          }
        }
        if (hChildren) {
          for (const hc of hChildren) {
            const built = this.#buildNode(doc, hc, undefined, isRoot, pendingFrames, adoptedMap);
            if (built) head.appendChild(built);
          }
        }
      } else if (cTag === "body") {
        const [bid, , bAttrs, bChildren] = child as [
          number,
          string,
          Record<string, string>?,
          DomNode[]?,
        ];
        if (isRoot) this.#registerNode(bid, body);
        if (bAttrs) {
          for (const [k, v] of Object.entries(bAttrs)) {
            this.#setAttr(body, "body", k, v);
          }
        }
        if (bChildren) {
          for (const bc of bChildren) {
            const built = this.#buildNode(doc, bc, undefined, isRoot, pendingFrames, adoptedMap);
            if (built) body.appendChild(built);
          }
        }
      } else {
        const built = this.#buildNode(doc, child, undefined, isRoot, pendingFrames, adoptedMap);
        if (built) doc.documentElement.appendChild(built);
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
      if (isRoot) this.#registerNode(id, txt);
      return txt;
    }

    if (node[1] === "#c") {
      const cmt = doc.createComment(node[2] as string);
      if (isRoot) this.#registerNode(id, cmt);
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
      else el = doc.createElement(tag);
    } catch {
      return null;
    }

    if (isRoot) this.#registerNode(id, el);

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
      if (isRoot) {
        this.#styleTexts.set(el, texts);
        for (const [tid] of texts) this.#styleOfText.set(tid, el);
      }
      this.#setStyleText(el, texts);
      return el;
    }

    // Recurse children, handling #s (ShadowRoot) and #f (nested iframe document)
    if (children) {
      const childParentNs =
        lowerTag === "foreignobject" ? undefined : ns;
      for (const child of children) {
        if (child[1] === "#s") {
          const [sId, , , sheetIds, sChildren] = child as [
            number,
            "#s",
            "open" | "closed",
            number[]?,
            DomNode[]?,
          ];
          let target: ShadowRoot | Element = el;
          if (typeof (el as HTMLElement).attachShadow === "function") {
            try {
              target = (el as HTMLElement).attachShadow({ mode: "open" });
            } catch {
              target = el;
            }
          }
          if (isShadowRoot(target)) this.#barsInto(target);
          if (isRoot) this.#registerNode(sId, target);
          if (sChildren) {
            for (const sc of sChildren) {
              const built = this.#buildNode(doc, sc, undefined, isRoot, pendingFrames, adoptedMap);
              if (built) target.appendChild(built);
            }
          }
          if (sheetIds && sheetIds.length > 0) {
            if (isShadowRoot(target)) {
              this.#applyAdoptedSheets(target, target, sheetIds, adoptedMap, isRoot);
            } else {
              this.#applyAdoptedSheets(doc, target, sheetIds, adoptedMap, isRoot);
            }
          }
        } else if (child[1] === "#f" && lowerTag === "iframe") {
          pendingFrames.push({
            iframe: el as HTMLIFrameElement,
            id,
            frame: child[2] as FrameSnapshot,
          });
        } else {
          const built = this.#buildNode(doc, child, childParentNs, isRoot, pendingFrames, adoptedMap);
          if (built) el.appendChild(built);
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
        const clean = this.#setSheetText(sheet, rec.css);
        if (isRoot) {
          this.#sheetMap.set(sid, sheet);
          this.#sheetCssText.set(sid, clean);
        }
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
      const clean = this.#setSheetText(el, css);
      if (fallbackParent !== doc) {
        fallbackParent.appendChild(el);
      } else if (doc.head) {
        doc.head.appendChild(el);
      }
      if (isRoot) {
        this.#sheetMap.set(sid, el);
        this.#sheetCssText.set(sid, clean);
      }
    }
  }

  #applyEvent(ev: DcastEvent, emit: boolean): void {
    const [ms, code, payload] = ev;
    switch (code) {
      case "mut":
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
        if (s.id === 0) {
          const doc = this.getDoc();
          if (doc) this.#applyScroll(doc, s.x, s.y);
        } else {
          const el = this.#nodeMap.get(s.id) as HTMLElement | undefined;
          if (el) {
            el.scrollLeft = s.x;
            el.scrollTop = s.y;
          }
        }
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
      case "can":
        this.#applyCanvas(payload as CanPayload);
        break;
      case "nav":
      case "log":
      case "net":
      case "mark":
        if (emit && this.#onEmitEvent) this.#onEmitEvent(ev);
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
        if (!parent) continue;
        const n = entry.n;

        if (n[1] === "#s" && parent.nodeType === 1) {
          const [sId, , , sheetIds, sChildren] = n as [
            number,
            "#s",
            "open" | "closed",
            number[]?,
            DomNode[]?,
          ];
          const el = parent as HTMLElement;
          const target: ShadowRoot | Element =
            typeof el.attachShadow === "function"
              ? el.shadowRoot || el.attachShadow({ mode: "open" })
              : el;
          if (isShadowRoot(target)) this.#barsInto(target);
          this.#registerNode(sId, target);
          if (sChildren) {
            for (const sc of sChildren) {
              const built = this.#buildNode(doc, sc, undefined, true, pendingFrames, emptyAdopted);
              if (built) target.appendChild(built);
            }
          }
          if (sheetIds && sheetIds.length > 0 && isShadowRoot(target)) {
            this.#applyAdoptedSheets(target, target, sheetIds, emptyAdopted, true);
          }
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
        const built = this.#buildNode(doc, n, pNs, true, pendingFrames, emptyAdopted);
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

      for (const pf of pendingFrames) {
        try {
          const subDoc = pf.iframe.contentDocument;
          if (subDoc) {
            this.#frameDocs.set(pf.id, subDoc);
            this.#renderFrameIntoDocument(subDoc, pf.frame, false);
          }
        } catch {
          // Ignore
        }
      }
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
        const el = node as Element;
        const tag = el.tagName.toLowerCase();
        const lowerName = name.toLowerCase();

        if (val === null) {
          if (tag === "iframe" && lowerName === "sandbox") continue;
          if (this.#tracker) this.#tracker.track(this.#tracker.key(el, name), () => {});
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
  }

  #applyCss(c: CssPayload): void {
    const doc = this.getDoc();
    if (!doc) return;

    if (c.op === "add" && c.sheetId !== undefined) {
      const el = doc.createElement("style");
      el.setAttribute("data-dc-sheet", String(c.sheetId));
      const clean = this.#setSheetText(el, c.css || "");
      doc.head?.appendChild(el);
      this.#sheetMap.set(c.sheetId, el);
      this.#sheetCssText.set(c.sheetId, clean);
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
        if (target) this.#tracker?.edited(target);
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
        if (target) this.#tracker?.edited(target);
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
        try {
          if (typeof el.close === "function" && el.open) el.close();
          else el.removeAttribute("open");
        } catch {
          el.removeAttribute("open");
        }
        try {
          if (typeof el.hidePopover === "function") el.hidePopover();
          el.removeAttribute("data-dc-popover-open");
        } catch {
          el.removeAttribute("data-dc-popover-open");
        }
      }
    }
    for (const item of next) {
      const el = this.#nodeMap.get(item.id) as (HTMLDialogElement & { showPopover?: () => void }) | undefined;
      if (!el) continue;
      if (item.kind === "dialog-modal") {
        try {
          if (typeof el.showModal === "function") {
            if (!el.open) el.showModal();
          } else {
            el.setAttribute("open", "");
          }
        } catch {
          el.setAttribute("open", "");
        }
      } else {
        try {
          if (typeof el.showPopover === "function") el.showPopover();
          else el.setAttribute("data-dc-popover-open", "");
        } catch {
          el.setAttribute("data-dc-popover-open", "");
        }
      }
    }
    this.#topLayerIds = nextIds;
  }

  #applyScroll(doc: Document, x: number, y: number): void {
    const win = doc.defaultView;
    if (win && (win.scrollX !== x || win.scrollY !== y)) {
      try {
        win.scrollTo(x, y);
      } catch {
        // Environment may not implement scrollTo
      }
    }
    if (doc.documentElement) {
      if (doc.documentElement.scrollLeft !== x) doc.documentElement.scrollLeft = x;
      if (doc.documentElement.scrollTop !== y) doc.documentElement.scrollTop = y;
    }
  }

  #applyPtr(p: PtrPayload, _ms: number, emit: boolean): void {
    this.#cursorState.x = p.x;
    this.#cursorState.y = p.y;
    if (p.id !== undefined) this.#cursorState.targetId = p.id;
    if (p.sel !== undefined) this.#cursorState.selector = p.sel;
    if (p.label !== undefined) this.#cursorState.label = p.label;

    if (p.k === "d") {
      this.#cursorState.down = true;
      this.#cursorState.clicking = false;
      if (!this.#localPointer) this.#setActive(p.id ?? null);
    } else if (p.k === "u") {
      this.#cursorState.down = false;
      this.#cursorState.clicking = false;
      if (!this.#localPointer) this.#setActive(null);
    } else if (p.k === "c") {
      this.#cursorState.clicking = true;
      if (emit && this.#onEmitEvent) {
        this.#onEmitEvent([_ms, "ptr", p]);
      }
    } else {
      this.#cursorState.clicking = false;
    }

    if (p.hover !== undefined && !this.#localPointer) {
      this.#setHoverSet(p.hover);
    }
    if (p.focus !== undefined) {
      this.#setFocus(p.focus);
    }
  }

  #setHoverSet(ids: number[]): void {
    const next = new Set(ids);
    for (const old of this.#hoverIds) {
      if (!next.has(old)) {
        const el = this.#nodeMap.get(old);
        if (el && el.nodeType === 1) (el as Element).classList.remove("dc-hover");
      }
    }
    for (const id of next) {
      if (!this.#hoverIds.has(id)) {
        const el = this.#nodeMap.get(id);
        if (el && el.nodeType === 1) (el as Element).classList.add("dc-hover");
      }
    }
    this.#hoverIds = next;
  }

  #setFocus(id: number | null): void {
    if (this.#focusId === id) return;
    if (this.#focusId !== null) {
      const prev = this.#nodeMap.get(this.#focusId);
      if (prev && prev.nodeType === 1) (prev as Element).classList.remove("dc-focus");
    }
    this.#focusId = id;
    if (id !== null) {
      const el = this.#nodeMap.get(id);
      if (el && el.nodeType === 1) (el as Element).classList.add("dc-focus");
    }
  }

  #setActive(id: number | null): void {
    if (this.#activeId === id) return;
    if (this.#activeId !== null) {
      const prev = this.#nodeMap.get(this.#activeId);
      if (prev && prev.nodeType === 1) (prev as Element).classList.remove("dc-active");
    }
    this.#activeId = id;
    if (id !== null) {
      const el = this.#nodeMap.get(id);
      if (el && el.nodeType === 1) (el as Element).classList.add("dc-active");
    }
  }

  #applySelection(sel: SelPayload): void {
    // The viewer's own selection is shown in live control; the recorded one would steal it.
    if (this.#localPointer) return;
    const doc = this.getDoc();
    if (!doc) return;
    const anchor = this.#nodeMap.get(sel.aId);
    const focus = this.#nodeMap.get(sel.fId);
    if (!anchor || !focus) return;
    try {
      const selection = doc.getSelection();
      if (!selection) return;
      if (typeof selection.setBaseAndExtent === "function") {
        selection.setBaseAndExtent(anchor, sel.aOff, focus, sel.fOff);
      } else {
        const range = doc.createRange();
        range.setStart(anchor, sel.aOff);
        range.setEnd(focus, sel.fOff);
        selection.removeAllRanges();
        selection.addRange(range);
      }
    } catch {
      // Ignore invalid offsets
    }
  }

  #applyCanvas(c: CanPayload): void {
    const node = this.#nodeMap.get(c.id);
    const doc = this.getDoc();
    if (!node || node.nodeType !== 1 || !doc) return;
    const blobUrl = this.#assetUrls.get(c.asset) || this.#resolveUrl(c.asset);
    if (!blobUrl) return;

    const el = node as HTMLCanvasElement;
    if (el.tagName.toLowerCase() === "canvas" && typeof el.getContext === "function") {
      try {
        const ctx = el.getContext("2d");
        if (ctx) {
          if (c.w > 0 && el.width !== c.w) el.width = c.w;
          if (c.h > 0 && el.height !== c.h) el.height = c.h;
          const img = new Image();
          img.onload = () => {
            try {
              ctx.clearRect(0, 0, el.width, el.height);
              ctx.drawImage(img, 0, 0, el.width, el.height);
            } catch {
              // Ignore draw errors
            }
          };
          img.src = blobUrl;
          return;
        }
      } catch {
        // Fallback to overlay <img> below
      }
    }

    // Fallback: sized <img> overlay preserving layout (e.g. <video> or headless canvas)
    let overlay = this.#canvasOverlays.get(c.id);
    if (!overlay) {
      overlay = doc.createElement("img");
      overlay.setAttribute("data-dc-canvas-overlay", String(c.id));
      overlay.setAttribute("alt", "");
      overlay.style.display = "block";
      overlay.style.width = c.w > 0 ? `${c.w}px` : "100%";
      overlay.style.height = c.h > 0 ? `${c.h}px` : "100%";
      overlay.style.objectFit = "contain";
      const parent = el.parentNode;
      if (parent) {
        parent.insertBefore(overlay, el.nextSibling);
      }
      this.#canvasOverlays.set(c.id, overlay);
    }
    overlay.src = blobUrl;
  }

  #setViewport(vp: DcastViewport): void {
    this.#viewport = { ...vp };
    this.iframe.style.width = `${vp.w}px`;
    this.iframe.style.height = `${vp.h}px`;
    this.#onViewportChange?.(this.#viewport);
  }

  #scrubAnimations(ms: number): void {
    const doc = this.getDoc();
    if (!doc || typeof doc.getAnimations !== "function") return;
    let anims: Animation[];
    try {
      anims = doc.getAnimations();
    } catch {
      return;
    }
    for (const anim of anims) {
      let start = this.#animStartMs.get(anim);
      if (start === undefined) {
        start = ms;
        this.#animStartMs.set(anim, start);
      }
      try {
        if (this.#playing) {
          anim.playbackRate = this.#rate;
          if (anim.playState === "paused") anim.play();
        } else {
          anim.pause();
        }
        anim.currentTime = Math.max(0, ms - start);
      } catch {
        // Ignore non-scrubbable animations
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

  #syncAudio(ms: number): void {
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
    let hold = !!d && !!this.#tracker?.holds(d);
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
    this.iframe.style.visibility = hold ? "hidden" : "";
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
    if (this.#tracker) this.#tracker.track(target, write, again, sheet);
    else write();
  }

  /** A rule inserted into `sheet` (its late urls are swapped in place when they land). */
  #ruleCss(sheet: object, rule: string): string {
    let out = "";
    this.#track({}, () => (out = sanitizeCss(rule, this.#resolveUrl)), undefined, sheet);
    return out;
  }

  /** The text of a recorded stylesheet value, sanitized: inline text, or a `text/css` asset's. */
  #cssOf(v: string): string {
    const h = sheetTextRef(v);
    if (h === null) return sanitizeCss(v, this.#resolveUrl);
    const text = this.#cssTexts.get(h);
    if (text !== undefined) return sanitizeCss(text, this.#resolveUrl);
    this.#tracker?.miss(h, true);
    return "";
  }

  /** Sets a stylesheet's text from its recorded value; returns the CSS applied. */
  #setSheetText(target: HTMLStyleElement | CSSStyleSheet, v: string): string {
    let out = "";
    this.#track(target, () => {
      out = this.#cssOf(v);
      if (isConstructedSheet(target)) target.replaceSync(out);
      else target.textContent = out;
    }, () => this.#setSheetText(target, v), target);
    return out;
  }

  /** A `<style>` element's text: its text children's values (inline or `text/css` assets). */
  #setStyleText(el: Element, texts: Array<[number, string]>): void {
    const vals = texts.map((t) => t[1]);
    this.#track(el, () => {
      el.textContent = vals.map((v) => this.#cssOf(v)).join("");
    });
  }

  #setAttr(el: Element, tag: string, name: string, v: string): void {
    const write = (): void => setElementAttr(el, tag, name, v, this.#resolveUrl);
    if (this.#tracker && v.includes("dcast://a/")) this.#track(this.#tracker.key(el, name), write);
    else write();
  }

  #registerNode(id: number, node: Node): void {
    this.#nodeMap.set(id, node);
    this.#nodeToId.set(node, id);
  }

  #unregisterSubtree(node: Node): void {
    const id = this.#nodeToId.get(node);
    if (id !== undefined) {
      this.#nodeMap.delete(id);
      this.#topLayerIds.delete(id);
      this.#hoverIds.delete(id);
      this.#canvasOverlays.delete(id);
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
