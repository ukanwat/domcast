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
} from "./sanitize";
import type {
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
  copyMode: boolean;
  syncAnimations: boolean;
  muted?: boolean;
  onViewportChange?: (vp: DcastViewport) => void;
  onEmitEvent?: (ev: DcastEvent) => void;
  onLink?: (href: string, nodeId: number | undefined, ms: number) => void;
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

/** Player base style of one replayed document: copy-mode selection, canvas layout, and that
 *  document's recorded scrollbar gutter (`gutter` px; 0 = the recording had none, so no replay
 *  scrollbars either; undefined = not recorded, so the browser default). The recorded color
 *  scheme is not set here: it is the page's preference, applied once on the replay <iframe>
 *  element, from which every document and nested frame inherits it exactly as live. */
function baseCss(select: string, gutter: number | undefined): string {
  return (
    // Scroll offsets are recorded state (`scroll`, `scr`): the replay never moves them by itself,
    // so no scroll anchoring (the live page's anchoring is already in the recorded offsets).
    // CSS transitions are history (they start from the style before a change, which a seek never
    // had): a replay starts none, so every path shows a change's end state.
    `*{overflow-anchor:none!important}*,::before,::after{transition:none!important}html,body{user-select:${select};-webkit-user-select:${select};}` +
    // Without scripts a <canvas> renders as its fallback content (an empty inline box). Lay it out
    // like the live replaced canvas: natural size and ratio from its width/height attributes
    // (author CSS still wins), baseline at its bottom, fallback content invisible, and no new
    // stacking context (so no paint/content-visibility containment). Its pixels are its background
    // (media.min.js). (A replay has no <video>: see buildNode.)
    "canvas{display:inline-block;contain:size;contain-intrinsic-size:attr(width px,300px) attr(height px,150px);aspect-ratio:attr(width type(<number>),300)/attr(height type(<number>),150);width:fit-content;min-width:0;min-height:0;overflow:hidden;white-space:nowrap;text-indent:-99in}canvas>*{display:none!important}" +
    // The recorded gutter is the document scroller's only: inner scrollers keep their own (a
    // global ::-webkit-scrollbar rule also removed theirs, e.g. a `scrollbar-gutter: stable` box).
    (gutter === undefined ? "" : gutter ? ":root{scrollbar-gutter:stable}" : "html{scrollbar-width:none}")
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
  private rootGutter: number | undefined;
  readonly iframe: HTMLIFrameElement;
  private readonly dcast: DcastDocument;
  private readonly assetUrls: Map<string, string>;
  private readonly resolveUrl: (u: string) => string;
  private readonly kfIndices: number[] = [];
  private readonly vpChanged?: (vp: DcastViewport) => void;
  private readonly emitEvent?: (ev: DcastEvent) => void;

  private copyMode: boolean;
  private syncAnimations: boolean;
  private muted: boolean;
  private playing = false;
  private rate = 1;

  private nodeMap = new Map<number, Node>();
  private nodeToId = new WeakMap<Node, number>();
  private frameDocs = new Map<number, Document>();
  private sheetMap = new Map<number, CSSStyleSheet | HTMLStyleElement>();
  private sheetCssText = new Map<number, string>();
  private topLayerIds = new Set<number>();

  /** Elements currently carrying each recorded-state class (`dc-hover`, `dc-focus`, ...). */
  private stateEls = new Map<string, Element[]>();
  /** Recorded scroll offset of each scroller (0 = the top document) at the current time. */
  private scrollState = new Map<number, [number, number]>();
  /** Recorded box size of each `content-visibility: auto` element (its skipped size is engine state). */
  private sizeState = new Map<number, number[] | null>();
  private docUrl = new WeakMap<Document, string>();
  private readonly linkClicked?: RendererOptions["onLink"];

  private injectedSeq = 0;
  private injectedCss = new Map<number, string>();
  private injectedStyleEls = new Map<number, HTMLStyleElement>();

  /** When each node last changed on the timeline (built, or its attributes), and the time of what is being applied. */
  private touched = new WeakMap<Node, number>();
  private nowMs = 0;
  /** Animations the player paused (not the page). */
  private frozen = new WeakSet<Animation>();
  private audioEntries: AudioEntry[] = [];
  /** Pixel tiles + synced media (`media.min.js`), set once loaded. */
  media: MediaExt | null = null;
  private audioInitialized = false;

  private currentKfIdx = -1;
  private currentEventIdx = 0;
  private currentMs = -1;
  private viewport: DcastViewport;
  private colorScheme: "light" | "dark";
  private baseStyleEl: HTMLStyleElement | null = null;

  private cursorState: InternalCursor = {
    x: 0,
    y: 0,
    down: false,
    clicking: false,
  };

  constructor(stageEl: HTMLElement, opts: RendererOptions) {
    this.dcast = opts.doc;
    this.assetUrls = opts.assetUrls;
    this.copyMode = opts.copyMode;
    this.syncAnimations = opts.syncAnimations;
    this.muted = opts.muted ?? false;
    this.vpChanged = opts.onViewportChange;
    this.emitEvent = opts.onEmitEvent;
    this.linkClicked = opts.onLink;
    this.resolveUrl = (u: string) => resolveAssetUrl(u, this.assetUrls);

    this.viewport = { ...opts.doc.meta.viewport };
    this.colorScheme = opts.doc.meta.colorScheme || "light";

    for (let i = 0; i < opts.doc.events.length; i++) {
      if (opts.doc.events[i][1] === "kf") this.kfIndices.push(i);
    }
    // Hard sandbox: NEVER allow-scripts, allow-forms, allow-popups, allow-top-navigation
    const iframe = document.createElement("iframe");
    iframe.setAttribute("sandbox", SANDBOX_ATTR);
    iframe.setAttribute("tabindex", this.copyMode ? "0" : "-1");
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
    s.width = `${this.viewport.w}px`;
    s.height = `${this.viewport.h}px`;
    s.background = this.colorScheme === "dark" ? "#0d1117" : "#fff";
    s.pointerEvents = this.copyMode ? "auto" : "none";

    stageEl.appendChild(iframe);
    this.iframe = iframe;
  }

  getDoc(): Document | null {
    return this.iframe.contentDocument;
  }

  getViewport(): DcastViewport {
    return this.viewport;
  }

  getCursor(): InternalCursor {
    return { ...this.cursorState };
  }

  getCurrentMs(): number {
    return Math.max(0, this.currentMs);
  }

  byId(id: number): Node | null {
    return this.nodeMap.get(id) ?? null;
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
    this.copyMode = enabled;
    this.iframe.style.pointerEvents = enabled ? "auto" : "none";
    this.iframe.setAttribute("tabindex", enabled ? "0" : "-1");
    this.updateBaseStyle();
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    for (const entry of this.audioEntries) {
      entry.el.muted = muted;
    }
  }

  injectCSS(css: string): () => void {
    const id = ++this.injectedSeq;
    const clean = sanitizeCss(css, this.resolveUrl);
    this.injectedCss.set(id, clean);
    this.mountInjectedStyle(id, clean);
    return () => {
      this.injectedCss.delete(id);
      const el = this.injectedStyleEls.get(id);
      if (el) {
        el.remove();
        this.injectedStyleEls.delete(id);
      }
    };
  }

  /**
   * Deterministic O(1) seek using binary search over keyframes.
   * Rebuilds from prior keyframe on backward jump or keyframe boundary crossing;
   * applies only incremental deltas when moving forward within the same keyframe epoch.
   */
  seek(targetMs: number, emit = false): void {
    const duration = this.dcast.meta.durationMs;
    const ms = Math.max(0, Math.min(targetMs, duration > 0 ? duration : targetMs));
    const events = this.dcast.events;
    const kfIdx = findKeyframeIndex(this.kfIndices, events, ms);

    if (kfIdx === -1) {
      // No keyframe at or before ms — ensure empty sandboxed CSP document exists
      if (this.currentKfIdx !== -2) {
        const doc = this.getDoc();
        if (doc) this.ensureSafeHead(doc);
        this.currentKfIdx = -2;
      }
      this.currentMs = ms;
      this.syncAudio(ms);
      return;
    }

    const mustRebuild =
      this.currentMs < 0 ||
      ms < this.currentMs ||
      kfIdx !== this.currentKfIdx;

    if (mustRebuild) {
      const kfEvent = events[kfIdx];
      if (kfEvent[1] === "kf") {
        this.nowMs = kfEvent[0];
        this.applyKeyframe(kfEvent[2].frame);
        this.restoreFocus(kfIdx);
      }
      this.currentKfIdx = kfIdx;
      this.currentEventIdx = kfIdx + 1;
    }

    while (
      this.currentEventIdx < events.length &&
      events[this.currentEventIdx][0] <= ms
    ) {
      const ev = events[this.currentEventIdx++];
      this.applyEvent(ev, emit);
    }
    this.applyState();

    this.currentMs = ms;

    if (this.syncAnimations) {
      this.scrubAnimations(ms);
    }
    this.syncAudio(ms);
  }

  /**
   * Resolves once the frame of the last seek() is complete: images decoded
   * and fonts loaded, so the next paint (any screenshot) shows exactly that frame. It does not wait
   * for requestAnimationFrame, which never fires in hidden or frameless (headless --dump-dom) views.
   */
  async settle(): Promise<void> {
    const doc = this.getDoc();
    const waits: Promise<unknown>[] = [];
    if (doc) {
      void doc.body?.offsetWidth; // style + layout, so the fonts the frame uses start loading
      for (const n of this.nodeMap.values()) {
        const img = n as HTMLImageElement;
        if (n.nodeName === "IMG" && !img.complete && img.decode) waits.push(img.decode().catch(() => {}));
      }
      if (doc.fonts) waits.push(doc.fonts.ready);
    }
    await Promise.all(waits);
    // Fonts and images change layout: offsets a shorter layout clamped now fit.
    this.applyState();
  }

  private syncAudio(ms: number): void {
    this.syncTracks(ms);
    this.media?.sync(ms, this.playing, this.rate, this.muted);
  }

  syncPlaybackState(playing: boolean, rate: number, ms: number): void {
    this.playing = playing;
    this.rate = rate;
    if (this.syncAnimations) this.scrubAnimations(ms);
    this.syncAudio(ms);
  }

  destroy(): void {
    for (const entry of this.audioEntries) {
      try {
        entry.el.pause();
        entry.el.removeAttribute("src");
        entry.el.load?.();
      } catch {
        // Ignore teardown errors
      }
    }
    this.audioEntries.length = 0;
    this.media?.destroy();
    this.nodeMap.clear();
    this.frameDocs.clear();
    this.sheetMap.clear();
    this.sheetCssText.clear();
    this.injectedStyleEls.clear();
    this.injectedCss.clear();
    this.iframe.remove();
  }

  private ensureSafeHead(doc: Document): HTMLHeadElement {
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

  private updateBaseStyle(): void {
    if (!this.baseStyleEl) return;
    const select = this.copyMode ? "text" : "none";
    this.baseStyleEl.textContent = baseCss(select, this.rootGutter);
  }

  private mountInjectedStyle(id: number, css: string): void {
    const doc = this.getDoc();
    if (!doc || !doc.head) return;
    let el = this.injectedStyleEls.get(id);
    if (!el) {
      el = doc.createElement("style");
      el.setAttribute("data-dc-inject", String(id));
      this.injectedStyleEls.set(id, el);
    }
    el.textContent = css;
    doc.head.appendChild(el);
  }

  private resetEpochState(): void {
    this.nodeMap.clear();
    this.frameDocs.clear();
    this.sheetMap.clear();
    this.sheetCssText.clear();
    this.topLayerIds.clear();
    this.stateEls.clear();
    this.scrollState.clear();
    this.sizeState.clear();
    this.injectedStyleEls.clear();
  }

  private applyKeyframe(frame: FrameSnapshot): void {
    const doc = this.getDoc();
    if (!doc) return;
    this.renderFrameIntoDocument(doc, frame, true);
  }

  private renderFrameIntoDocument(
    doc: Document,
    frame: FrameSnapshot,
    isRoot: boolean,
  ): void {
    if (isRoot) {
      this.resetEpochState();
      this.setViewport(frame.vp);
      this.colorScheme = frame.colorScheme || this.dcast.meta.colorScheme || "light";
      this.iframe.style.background = this.colorScheme === "dark" ? "#0d1117" : "#fff";
      // A frame's `prefers-color-scheme` follows its iframe element's used color-scheme, so the
      // recorded scheme applies whatever the host page's or viewer's preference is.
      this.iframe.style.colorScheme = this.colorScheme;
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
    doc.addEventListener("click", this.onClick, true);
    doc.addEventListener("auxclick", this.onClick, true);
    this.docUrl.set(doc, frame.url);

    const head = this.ensureSafeHead(doc);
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
    const csp = doc.createElement("meta");
    csp.setAttribute("http-equiv", "Content-Security-Policy");
    csp.setAttribute("content", CSP_POLICY);
    head.appendChild(csp);

    // Base style: this document's own recorded gutter (the top document predates the field in
    // older files: keep a stable gutter there) and copy-mode user-select
    const baseStyle = doc.createElement("style");
    baseStyle.setAttribute("data-dc-base", "");
    const select = isRoot && this.copyMode ? "text" : "none";
    const gutter = isRoot ? frame.scrollbar ?? 1 : frame.scrollbar;
    if (isRoot) this.rootGutter = gutter;
    baseStyle.textContent = baseCss(select, gutter);
    head.appendChild(baseStyle);
    if (isRoot) this.baseStyleEl = baseStyle;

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
        const styleEl = this.createSheetStyleEl(doc, sheet);
        head.appendChild(styleEl);
        localSheets.set(sheet.id, styleEl);
        if (isRoot) {
          this.sheetMap.set(sheet.id, styleEl);
          this.sheetCssText.set(sheet.id, styleEl.textContent || "");
        }
      }
    }

    // Build DOM tree
    const rootTree = frame.tree;
    if (rootTree && rootTree[1] === "#doc") {
      this.registerNode(rootTree[0], doc);
      const children = (rootTree[3] as DomNode[] | undefined) || [];
      for (const child of children) {
        if (child[1] === "#d") {
          this.applyDoctype(doc, child[2] as string);
          this.registerNode(child[0], doc.doctype || doc);
        } else if (child[1].toLowerCase() === "html") {
          this.populateHtmlNode(doc, head, body, child, isRoot, pendingFrames, adoptedMap);
        } else {
          const built = this.buildNode(doc, child, undefined, isRoot, pendingFrames, adoptedMap);
          if (built) body.appendChild(built);
        }
      }
    } else if (rootTree) {
      const built = this.buildNode(doc, rootTree, undefined, isRoot, pendingFrames, adoptedMap);
      if (built) body.appendChild(built);
    }

    // Apply document-level adoptedStyleSheets in exact order
    // Absent = the document adopts nothing (shadow roots list their own adopted sheets).
    const docAdoptedIds = frame.adoptedSheets || [];
    this.applyAdoptedSheets(doc, head, docAdoptedIds, adoptedMap, isRoot);

    // Also store adopted sheets that weren't referenced yet into sheetMap
    if (isRoot) {
      for (const [sid, rec] of adoptedMap) {
        if (!this.sheetMap.has(sid)) {
          const clean = sanitizeCss(rec.css, this.resolveUrl);
          if (supportsAdoptedSheets(doc)) {
            const sheet = new (sheetCtor(doc)!)();
            sheet.replaceSync(clean);
            this.sheetMap.set(sid, sheet);
            this.sheetCssText.set(sid, clean);
          } else {
            const el = doc.createElement("style");
            el.setAttribute("data-dc-adopted", String(sid));
            el.textContent = clean;
            this.sheetMap.set(sid, el);
            this.sheetCssText.set(sid, clean);
          }
        }
      }
    }

    // Populate deferred nested #f iframes now that they are connected
    for (const pf of pendingFrames) {
      try {
        const subDoc = pf.iframe.contentDocument;
        if (subDoc) {
          this.frameDocs.set(pf.id, subDoc);
          this.renderFrameIntoDocument(subDoc, pf.frame, false);
        }
      } catch {
        // Ignore inaccessible iframe
      }
    }

    // Restore live form input states
    if (frame.inputs) {
      for (const inp of frame.inputs) {
        this.applyInputState(inp);
      }
    }

    // Restore top-layer dialogs/popovers
    if (isRoot && frame.topLayer) {
      this.applyTopLayer(frame.topLayer);
    }

    // Scroll position: state, applied once the whole frame (and every event up to t) is in place
    if (frame.scroll && tree) this.scrollState.set(isRoot ? 0 : tree[0], frame.scroll);
    for (const [id, w, h] of frame.sizes || []) this.sizeState.set(id, [w, h]);

    // Re-attach user injected CSS at end of <head> so it always wins cascade
    if (isRoot) {
      for (const [id, css] of this.injectedCss) {
        this.mountInjectedStyle(id, css);
      }
    }
  }

  private applyDoctype(doc: Document, name: string): void {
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

  private populateHtmlNode(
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
    this.registerNode(id, doc.documentElement);
    if (rawAttrs) {
      for (const [k, v] of Object.entries(rawAttrs)) {
        setElementAttr(doc.documentElement, "html", k, v, this.resolveUrl);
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
        this.registerNode(hid, head);
        if (hAttrs) {
          for (const [k, v] of Object.entries(hAttrs)) {
            setElementAttr(head, "head", k, v, this.resolveUrl);
          }
        }
        if (hChildren) {
          for (const hc of hChildren) {
            const built = this.buildNode(doc, hc, undefined, isRoot, pendingFrames, adoptedMap);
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
        this.registerNode(bid, body);
        if (bAttrs) {
          for (const [k, v] of Object.entries(bAttrs)) {
            setElementAttr(body, "body", k, v, this.resolveUrl);
          }
        }
        if (bChildren) {
          for (const bc of bChildren) {
            const built = this.buildNode(doc, bc, undefined, isRoot, pendingFrames, adoptedMap);
            if (built) body.appendChild(built);
          }
        }
      } else {
        const built = this.buildNode(doc, child, undefined, isRoot, pendingFrames, adoptedMap);
        if (built) doc.documentElement.appendChild(built);
      }
    }
  }

  private buildNode(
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
      this.registerNode(id, txt);
      return txt;
    }

    if (node[1] === "#c") {
      const cmt = doc.createComment(node[2] as string);
      this.registerNode(id, cmt);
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

    this.registerNode(id, el);

    // Apply sanitized attributes
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (isForbiddenAttr(k)) continue;
        setElementAttr(el, tag, k, v, this.resolveUrl);
      }
    }

    // Force strict sandbox on any recorded <iframe>
    if (lowerTag === "iframe") {
      el.setAttribute("sandbox", SANDBOX_ATTR);
    }

    // Reconstruct <style> contents with CSS sanitizer
    if (lowerTag === "style") {
      let cssText = "";
      const textIds: number[] = [];
      if (children) {
        for (const ch of children) {
          if (ch[1] === "#t") {
            cssText += ch[2];
            textIds.push(ch[0] as number);
          }
        }
      }
      el.textContent = sanitizeCss(cssText, this.resolveUrl);
      // The style's text node keeps its recorded id, so later `txt` updates of the sheet text
      // (rules inserted at runtime, e.g. CSS-in-JS) apply at once, not at the next keyframe.
      if (textIds.length === 1 && el.firstChild) this.registerNode(textIds[0], el.firstChild);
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
          this.registerNode(sId, target);
          if (sChildren) {
            for (const sc of sChildren) {
              const built = this.buildNode(doc, sc, undefined, isRoot, pendingFrames, adoptedMap);
              if (built) target.appendChild(built);
            }
          }
          if (sheetIds && sheetIds.length > 0) {
            if (isShadowRoot(target)) {
              this.applyAdoptedSheets(target, target, sheetIds, adoptedMap, isRoot);
            } else {
              this.applyAdoptedSheets(doc, target, sheetIds, adoptedMap, isRoot);
            }
          }
        } else if (child[1] === "#f" && lowerTag === "iframe") {
          pendingFrames.push({
            iframe: el as HTMLIFrameElement,
            id,
            frame: child[2] as FrameSnapshot,
          });
        } else {
          const built = this.buildNode(doc, child, childParentNs, isRoot, pendingFrames, adoptedMap);
          if (built) el.appendChild(built);
        }
      }
    }

    return el;
  }

  private createSheetStyleEl(doc: Document, sheet: StyleSheetRecord): HTMLStyleElement {
    const el = doc.createElement("style");
    el.setAttribute("data-dc-sheet", String(sheet.id));
    if (sheet.media) el.setAttribute("media", sheet.media);
    el.textContent = sanitizeCss(sheet.css, this.resolveUrl);
    if (sheet.disabled) {
      el.setAttribute("data-dc-disabled", "1");
      if (el.sheet) el.sheet.disabled = true;
    }
    return el;
  }

  private applyAdoptedSheets(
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
        const existing = this.sheetMap.get(sid);
        if (isConstructedSheet(existing)) {
          sheets.push(existing);
          continue;
        }
        const rec = adoptedMap.get(sid);
        if (!rec) continue;
        const clean = sanitizeCss(rec.css, this.resolveUrl);
        const sheet = new (sheetCtor(doc)!)();
        sheet.replaceSync(clean);
        if (isRoot) {
          this.sheetMap.set(sid, sheet);
          this.sheetCssText.set(sid, clean);
        }
        sheets.push(sheet);
      }
      owner.adoptedStyleSheets = sheets;
      return;
    }

    // Fallback for environments without constructable stylesheets (e.g., jsdom)
    for (const sid of sheetIds) {
      const rec = adoptedMap.get(sid);
      const css = rec ? sanitizeCss(rec.css, this.resolveUrl) : this.sheetCssText.get(sid);
      if (css === undefined) continue;
      const el = doc.createElement("style");
      el.setAttribute("data-dc-adopted", String(sid));
      el.textContent = css;
      if (fallbackParent !== doc) {
        fallbackParent.appendChild(el);
      } else if (doc.head) {
        doc.head.appendChild(el);
      }
      if (isRoot) {
        this.sheetMap.set(sid, el);
        this.sheetCssText.set(sid, css);
      }
    }
  }

  private applyEvent(ev: DcastEvent, emit: boolean): void {
    const [ms, code, payload] = ev;
    switch (code) {
      case "mut":
        this.nowMs = ms;
        this.applyMut(payload as MutPayload);
        break;
      case "css":
        this.applyCss(payload as CssPayload);
        break;
      case "inp":
        this.applyInputState(payload as InpPayload);
        break;
      case "scr": {
        const s = payload as ScrPayload;
        // Re-inserted, so offsets apply in recorded order: when two ids are one scroller (the
        // window and its scrolling <html>), the latest recorded offset wins.
        this.scrollState.delete(s.id);
        this.scrollState.set(s.id, [s.x, s.y]);
        break;
      }
      case "ptr":
        this.applyPtr(payload as PtrPayload, ms, emit);
        break;
      case "sel":
        this.applySelection(payload as SelPayload);
        break;
      case "vp":
        this.setViewport(payload as DcastViewport);
        break;
      // `can` and `tile` frames: media.min.js shows them (sync).
      case "nav":
      case "log":
      case "net":
      case "mark":
        if (emit && this.emitEvent) this.emitEvent(ev);
        break;
      case "kf":
        // Keyframes handled by seek() rebuild path
        break;
    }
  }

  private applyMut(m: MutPayload): void {
    const doc = this.getDoc();
    if (!doc) return;

    if (m.rem) {
      for (const id of m.rem) {
        const node = this.nodeMap.get(id);
        if (node) {
          this.unregisterSubtree(node);
          node.parentNode?.removeChild(node);
        }
      }
    }

    if (m.add) {
      const pendingFrames: PendingFrame[] = [];
      const emptyAdopted = new Map<number, StyleSheetRecord>();
      for (const entry of m.add) {
        const parent = this.nodeMap.get(entry.p);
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
          this.registerNode(sId, target);
          if (sChildren) {
            for (const sc of sChildren) {
              const built = this.buildNode(doc, sc, undefined, true, pendingFrames, emptyAdopted);
              if (built) target.appendChild(built);
            }
          }
          if (sheetIds && sheetIds.length > 0 && isShadowRoot(target)) {
            this.applyAdoptedSheets(target, target, sheetIds, emptyAdopted, true);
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

        // An add of a node id that already exists is a move: the live node (and any live
        // node of the added subtree) leaves its old place first, so nothing is ever duplicated.
        this.detachExisting(n);
        const parentEl = parent.nodeType === 1 ? (parent as Element) : null;
        const pNs = parentEl?.namespaceURI === SVG_NS && parentEl.tagName.toLowerCase() !== "foreignobject"
          ? "svg"
          : parentEl?.namespaceURI === MATH_NS
            ? "math"
            : undefined;
        const built = this.buildNode(parent.ownerDocument || doc, n, pNs, true, pendingFrames, emptyAdopted);
        if (!built) continue;

        // Protect CSP meta: never let mutations insert before it in <head>
        if (entry.prev === null) {
          const ref =
            parent === doc.head && doc.head.firstChild
              ? doc.head.firstChild.nextSibling
              : parent.firstChild;
          parent.insertBefore(built, ref);
        } else if (typeof entry.prev === "number") {
          const prevNode = this.nodeMap.get(entry.prev);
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
            this.frameDocs.set(pf.id, subDoc);
            this.renderFrameIntoDocument(subDoc, pf.frame, false);
          }
        } catch {
          // Ignore
        }
      }
    }

    if (m.txt) {
      for (const [id, text] of m.txt) {
        const node = this.nodeMap.get(id);
        if (!node) continue;
        const parentTag = node.parentNode && node.parentNode.nodeType === 1
          ? (node.parentNode as Element).tagName.toLowerCase()
          : "";
        node.nodeValue = parentTag === "style"
          ? sanitizeCss(text, this.resolveUrl)
          : text;
      }
    }

    if (m.attr) {
      for (const [id, name, val] of m.attr) {
        const node = this.nodeMap.get(id);
        if (!node || node.nodeType !== 1) continue;
        this.touched.set(node, this.nowMs);
        const el = node as Element;
        const tag = el.tagName.toLowerCase();
        const lowerName = name.toLowerCase();

        if (val === null) {
          if (tag === "iframe" && lowerName === "sandbox") continue;
          el.removeAttribute(name);
          continue;
        }

        if (isForbiddenTag(tag) || isForbiddenAttr(lowerName)) continue;
        if (tag === "meta" && isForbiddenMeta({ [name]: val })) {
          this.unregisterSubtree(el);
          el.remove();
          continue;
        }
        setElementAttr(el, tag, name, val, this.resolveUrl);
      }
    }

    if (m.top) {
      this.applyTopLayer(m.top);
    }

    for (const [id, wh] of m.size || []) this.sizeState.set(id, wh);
  }

  private applyCss(c: CssPayload): void {
    const doc = this.getDoc();
    if (!doc) return;

    if (c.op === "add" && c.sheetId !== undefined) {
      const clean = sanitizeCss(c.css || "", this.resolveUrl);
      const el = doc.createElement("style");
      el.setAttribute("data-dc-sheet", String(c.sheetId));
      el.textContent = clean;
      doc.head?.appendChild(el);
      this.sheetMap.set(c.sheetId, el);
      this.sheetCssText.set(c.sheetId, clean);
      // Keep injected CSS last
      for (const inj of this.injectedStyleEls.values()) doc.head?.appendChild(inj);
      return;
    }

    if (c.op === "replace" && c.sheetId !== undefined) {
      const clean = sanitizeCss(c.css || "", this.resolveUrl);
      this.sheetCssText.set(c.sheetId, clean);
      const target = this.sheetMap.get(c.sheetId);
      if (isConstructedSheet(target)) {
        target.replaceSync(clean);
      } else if (target) {
        target.textContent = clean;
      }
      return;
    }

    if (c.op === "insert" && c.sheetId !== undefined && c.rule) {
      const cleanRule = sanitizeCss(c.rule, this.resolveUrl);
      const target = this.sheetMap.get(c.sheetId);
      const live = liveSheet(target);
      if (live) {
        try {
          live.insertRule(cleanRule, c.idx ?? live.cssRules.length);
        } catch {
          // Ignore invalid rule
        }
      } else if (target) {
        const prev = this.sheetCssText.get(c.sheetId) || "";
        const next = prev ? `${prev}\n${cleanRule}` : cleanRule;
        this.sheetCssText.set(c.sheetId, next);
        (target as HTMLStyleElement).textContent = next;
      }
      return;
    }

    if (c.op === "delete" && c.sheetId !== undefined && c.idx !== undefined) {
      const live = liveSheet(this.sheetMap.get(c.sheetId));
      if (live) {
        try {
          live.deleteRule(c.idx);
        } catch {
          // Ignore out-of-range
        }
      }
      return;
    }

    if (c.op === "adopted" && c.sheetIds) {
      const ownerNode = c.ownerId ? this.nodeMap.get(c.ownerId) : doc;
      if (ownerNode === doc || isShadowRoot(ownerNode)) {
        const target = ownerNode as Document | ShadowRoot;
        this.applyAdoptedSheets(target, target, c.sheetIds, new Map(), true);
      }
    }
  }

  private applyInputState(inp: InputState | InpPayload): void {
    const node = this.nodeMap.get(inp.id);
    if (!node || node.nodeType !== 1) return;
    const el = node as HTMLInputElement & HTMLSelectElement & HTMLTextAreaElement;
    if (inp.val !== undefined) el.value = inp.val;
    if (inp.chk !== undefined) el.checked = inp.chk;
    if (inp.sel !== undefined) el.selectedIndex = inp.sel;
  }

  private applyTopLayer(next: TopLayerState[]): void {
    const nextIds = new Set(next.map((t) => t.id));
    for (const oldId of this.topLayerIds) {
      if (!nextIds.has(oldId)) {
        const el = this.nodeMap.get(oldId) as (HTMLDialogElement & { hidePopover?: () => void }) | undefined;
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
      const el = this.nodeMap.get(item.id) as (HTMLDialogElement & { showPopover?: () => void }) | undefined;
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
    this.topLayerIds = nextIds;
  }

  /**
   * Sets every scroller to its recorded offset at the current time. Offsets are state: applied
   * after all DOM changes up to t (an offset set before later mutations would be laid out against
   * the wrong content) and instantly (author `scroll-behavior: smooth` would lag behind the
   * recording). Playback and seek reach the same offsets at the same t.
   */
  private applyState(): void {
    // A `content-visibility: auto` element has its recorded box (border box, from the engine).
    // Live, its size depends on whether it was rendered, and on what it last rendered at: state
    // the replay neither shares (a seek never rendered it) nor should depend on (whether the
    // replay is on screen decides what renders). So the box is set, not left to rendering.
    for (const [id, wh] of this.sizeState) {
      const el = this.nodeMap.get(id) as HTMLElement | undefined;
      const cs = el?.style && el.ownerDocument.defaultView?.getComputedStyle(el);
      if (!cs) continue;
      for (const [i, d, a, b] of [[0, "width", "left", "right"], [1, "height", "top", "bottom"]] as const) {
        const edge = cs.boxSizing[0] === "b" ? [] : [`padding-${a}`, `padding-${b}`, `border-${a}-width`, `border-${b}-width`];
        const v = wh ? `${Math.max(0, edge.reduce((n, p) => n - parseFloat(cs.getPropertyValue(p)), wh[i]))}px` : "";
        // Setting "" removes it (the element is no longer recorded as content-visibility: auto).
        if (el.style.getPropertyValue(d) !== v) el.style.setProperty(d, v, "important");
      }
    }
    for (const [id, [x, y]] of this.scrollState) {
      const n = id === 0 ? this.getDoc() : this.nodeMap.get(id);
      const el = (n?.nodeType === 9 ? (n as Document).scrollingElement : n) as Element | null | undefined;
      // Setting the offset it already has is a no-op. (No layout, no scrollTo: jsdom.)
      el?.scrollTo?.({ left: x, top: y, behavior: "instant" });
    }
  }

  private applyPtr(p: PtrPayload, _ms: number, emit: boolean): void {
    this.cursorState.x = p.x;
    this.cursorState.y = p.y;
    if (p.id !== undefined) this.cursorState.targetId = p.id;
    if (p.sel !== undefined) this.cursorState.selector = p.sel;
    if (p.label !== undefined) this.cursorState.label = p.label;

    if (p.k === "d") {
      this.cursorState.down = true;
      this.cursorState.clicking = false;
      this.setActive(p.id ?? null);
    } else if (p.k === "u") {
      this.cursorState.down = false;
      this.cursorState.clicking = false;
      this.setActive(null);
    } else if (p.k === "c") {
      this.cursorState.clicking = true;
      if (emit && this.emitEvent) {
        this.emitEvent([_ms, "ptr", p]);
      }
    } else {
      this.cursorState.clicking = false;
    }

    if (p.hover !== undefined) {
      this.setState("dc-hover", p.hover.map((id) => this.nodeMap.get(id) as Element).filter((n) => n?.nodeType === 1));
    }
    if (p.focus !== undefined) this.setFocus(p);
  }

  /** Focus is state: `focus` names the focused element (0 = the document: none); a ptr without it
   *  leaves the focus as it is. */
  private setFocus(p: PtrPayload): void {
    const chain = this.chain(p.focus);
    this.setState("dc-focus", chain.slice(0, 1));
    this.setState("dc-focus-visible", p.fv ? chain.slice(0, 1) : []);
    this.setState("dc-focus-within", chain);
  }

  /** After a rebuild from keyframe `kfIdx`, the focus as of it: the last focus or blur before it
   *  in its document (as playback has it), whether or not the recording re-states it there. */
  private restoreFocus(kfIdx: number): void {
    const events = this.dcast.events;
    const epoch = (events[kfIdx][2] as { epoch: number }).epoch;
    for (let i = kfIdx; i--; ) {
      const [, code, p] = events[i] as [number, string, PtrPayload];
      if (p.epoch !== epoch && code === "kf") return;
      if (p.epoch === epoch && code === "ptr" && p.focus !== undefined) return this.setFocus(p);
    }
  }

  /** The element and its flat-tree ancestors (`:active` and `:focus-within` match the whole chain). */
  private chain(id: number | null | undefined): Element[] {
    const out: Element[] = [];
    let n: Node | undefined | null = id == null ? null : this.nodeMap.get(id);
    while (n) {
      if (n.nodeType === 1) out.push(n as Element);
      n = n.parentNode || (n as ShadowRoot).host;
    }
    return out;
  }

  /** Recorded interaction state as classes; the player maps `:hover` etc. onto them (sanitize.ts). */
  private setState(cls: string, els: Element[]): void {
    for (const el of this.stateEls.get(cls) || []) el.classList.remove(cls);
    for (const el of els) el.classList.add(cls);
    this.stateEls.set(cls, els);
  }

  private setActive(id: number | null): void {
    this.setState("dc-active", this.chain(id));
  }

  private applySelection(sel: SelPayload): void {
    const doc = this.getDoc();
    if (!doc) return;
    const anchor = this.nodeMap.get(sel.aId);
    const focus = this.nodeMap.get(sel.fId);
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

  /** Capture-phase guard on every replay document (see renderFrameIntoDocument). */
  private onClick = (e: Event): void => {
    e.preventDefault();
    for (const t of e.composedPath()) {
      const a = t as Element;
      let href = a.nodeType === 1 && (a.localName === "a" || a.localName === "area")
        ? a.getAttribute("href") ?? a.getAttribute("xlink:href")
        : null;
      if (href !== null) {
        try {
          href = new URL(href, this.docUrl.get(a.ownerDocument) || undefined).href;
        } catch {
          // Keep the recorded value
        }
        this.linkClicked?.(href, this.nodeToId.get(a), this.getCurrentMs());
        return;
      }
    }
  };

  private setViewport(vp: DcastViewport): void {
    this.viewport = { ...vp };
    this.iframe.style.width = `${vp.w}px`;
    this.iframe.style.height = `${vp.h}px`;
    this.vpChanged?.(this.viewport);
  }

  private scrubAnimations(ms: number): void {
    const doc = this.getDoc();
    if (!doc || typeof doc.getAnimations !== "function") return;
    let anims: Animation[];
    try {
      anims = doc.getAnimations();
    } catch {
      return;
    }
    for (const anim of anims) {
      // From when its element last changed on the timeline (added, or its or an ancestor's
      // attributes), or the keyframe that built it: the same on every path, never when this replay
      // saw it first. One the page paused itself (`animation-play-state`) stays as it is. Recorded
      // animations are then timed from their engine record (`anims`, media.min.js).
      // The player freezes with pause(), not a zero rate: one in its delay (before phase) at a
      // zero rate is not current, so getAnimations() would drop it and no later seek could time it.
      // Only an animation on the document timeline has a time: a scroll- or view-driven one
      // (`animation-timeline: scroll()/view()`) follows the scroll state, so it is left alone.
      if (anim.timeline !== doc.timeline || (anim.playState === "paused" && !this.frozen.has(anim))) continue;
      let start = 0;
      for (let n: Node | null = (anim.effect as KeyframeEffect | null)?.target || null; n; n = n.parentNode || (n as ShadowRoot).host) start = Math.max(start, this.touched.get(n) ?? 0);
      try {
        this.frozen.add(anim);
        if (this.playing) {
          anim.playbackRate = this.rate;
          anim.play();
        } else anim.pause();
        anim.currentTime = Math.max(0, ms - start);
      } catch (e) {
        console.debug("domcast: animation not timed", e);
      }
    }
  }

  private initAudio(): void {
    if (this.audioInitialized) return;
    this.audioInitialized = true;
    const tracks = this.dcast.audio;
    if (!tracks || tracks.length === 0 || typeof Audio === "undefined") return;
    for (const track of tracks) {
      const url = this.assetUrls.get(track.asset);
      if (!url) continue;
      try {
        const el = new Audio(url);
        el.preload = "auto";
        el.volume = Math.max(0, Math.min(1, track.gain ?? 1));
        el.muted = this.muted;
        this.audioEntries.push({ el, track });
      } catch {
        // Ignore unsupported audio environment
      }
    }
  }

  private syncTracks(ms: number): void {
    if (!this.dcast.audio || this.dcast.audio.length === 0) return;
    this.initAudio();
    for (const { el, track } of this.audioEntries) {
      const trackLocalSec = (ms - track.startMs + (track.offsetMs ?? 0)) / 1000;
      const inRange = ms >= track.startMs;
      try {
        el.playbackRate = this.rate;
        if (!inRange) {
          if (!el.paused) el.pause();
          el.currentTime = Math.max(0, (track.offsetMs ?? 0) / 1000);
          continue;
        }
        if (Math.abs(el.currentTime - trackLocalSec) > 0.15) {
          el.currentTime = Math.max(0, trackLocalSec);
        }
        if (this.playing && !this.muted) {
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

  private registerNode(id: number, node: Node): void {
    this.touched.set(node, this.nowMs);
    this.nodeMap.set(id, node);
    this.nodeToId.set(node, id);
  }

  private detachExisting(n: DomNode): void {
    const stack: DomNode[] = [n];
    while (stack.length > 0) {
      const cur = stack.pop()!;
      const live = this.nodeMap.get(cur[0]);
      if (live && live.nodeType !== 11) {
        this.unregisterSubtree(live);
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

  private unregisterSubtree(node: Node): void {
    const id = this.nodeToId.get(node);
    if (id !== undefined) {
      this.nodeMap.delete(id);
      this.topLayerIds.delete(id);
    }
    if (node.nodeType === 1) {
      const sr = (node as HTMLElement).shadowRoot;
      if (sr) this.unregisterSubtree(sr);
    }
    let ch = node.firstChild;
    while (ch) {
      const next = ch.nextSibling;
      this.unregisterSubtree(ch);
      ch = next;
    }
  }
}
