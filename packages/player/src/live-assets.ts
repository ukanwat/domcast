import type { AssetTracker } from "./types";

const REF = /dcast:\/\/a\/[0-9a-f]{16,64}/g;

/** `family|style|weight` of the text in the viewport (a sample of points on a grid: what the
 *  page shows first), with that text's characters. */
function visibleFonts(doc: Document): Map<string, string> {
  const out = new Map<string, string>();
  const w = doc.documentElement.clientWidth;
  const h = doc.documentElement.clientHeight;
  const seen = new Set<Element>();
  for (let y = 4; y < h; y += 24) {
    for (let x = 4; x < w; x += 24) {
      const el = doc.elementFromPoint?.(x, y);
      if (!el || seen.has(el)) continue;
      seen.add(el);
      if (![...el.childNodes].some((n) => n.nodeType === 3 && n.nodeValue!.trim())) continue;
      const cs = doc.defaultView!.getComputedStyle(el);
      const text = el.textContent!.slice(0, 200);
      for (const f of cs.fontFamily.split(",")) {
        const k = `${unquote(f)}|${cs.fontStyle === "normal" ? "normal" : "italic"}|${parseInt(cs.fontWeight) || 400}`;
        out.set(k, (out.get(k) ?? "") + text);
      }
    }
  }
  return out;
}

const unquote = (f: string): string => f.trim().replace(/^["']|["']$/g, "").toLowerCase();

/** Whether visible text (`used`, see visibleFonts) is drawn with this face: its family, its style
 *  (normal or not), a weight in its range, and a character in its `unicode-range` (a browser
 *  loads only the subsets of a family that the text's characters need). */
const shownBy = (used: Map<string, string>) => (r: CSSFontFaceRule): boolean => {
  const st = r.style;
  const fam = unquote(st.getPropertyValue("font-family"));
  const style = /italic|oblique/.test(st.getPropertyValue("font-style")) ? "italic" : "normal";
  const ws = st.getPropertyValue("font-weight").replace(/normal/g, "400").replace(/bold/g, "700").split(/\s+/).map(Number).filter((n) => n > 0);
  const [lo, hi] = ws.length ? [ws[0], ws[ws.length - 1]] : [1, 1000];
  const ranges = [...st.getPropertyValue("unicode-range").matchAll(/U\+([0-9a-f?]+)(?:-([0-9a-f]+))?/gi)].map((m) => [
    parseInt(m[1].replace(/\?/g, "0"), 16),
    parseInt(m[2] ?? m[1].replace(/\?/g, "f"), 16),
  ]);
  for (const [u, text] of used) {
    const [f, s, wt] = u.split("|");
    if (f !== fam || s !== style || +wt < lo - 100 || +wt > hi + 100) continue;
    if (!ranges.length) return true;
    for (const ch of text) {
      const c = ch.codePointAt(0)!;
      if (ranges.some(([a, b]) => c >= a && c <= b)) return true;
    }
  }
  return false;
};

/**
 * Assets that land after the state that uses them (live streams). A write that used assets not
 * here yet is indexed by their hashes; when one lands, the writes waiting for it run again,
 * once each, before the next paint. The cost is proportional to the writes waiting, never to
 * the document.
 */
export class LateAssets implements AssetTracker {
  /** Asset hash -> target -> do it again. */
  private waiting = new Map<string, Map<object, () => void>>();
  private waitingOf = new Map<object, string[]>();
  /** Stylesheet texts still to come, oldest first. */
  private texts = new Set<string>();
  /** Assets the server cannot supply: never waited for (as a browser on a load error). */
  private gone = new Set<string>();
  private misses: string[] | null = null;
  private textMissed = false;
  private due = new Map<object, () => void>();
  private raf = 0;
  private keys = new WeakMap<Element, Map<string, object>>();
  /** Sheets with rules inserted or deleted since their text was set. */
  private edits = new WeakSet<object>();

  /** `assetUrls`: blob URLs of the assets here, by hash. */
  /** Runs the writes redone together when assets land (live.ts: what they restyle shows at once). */
  redo: (writes: () => void) => void = (writes) => writes();

  constructor(private readonly assetUrls: Map<string, string>) {}

  track(target: object, write: () => void, again?: () => void, sheet?: object): void {
    const outer = this.misses;
    const outerText = this.textMissed;
    const misses: string[] = [];
    this.misses = misses;
    this.textMissed = false;
    if (sheet && again) this.edits.delete(sheet);
    try {
      write();
    } finally {
      const textMissed = this.textMissed;
      this.misses = outer;
      this.textMissed = outerText || textMissed;
      outer?.push(...misses);
      // A sheet whose text is here keeps the rules edited since: late urls are swapped in them.
      // Redone when an input lands, tracked again: what it still lacks (a stylesheet text
      // landed, its fonts did not yet) is waited for in turn; nothing is resolved only once.
      const rewrite = again ?? (() => this.track(target, write, undefined, sheet));
      const redo = sheet && !textMissed ? () => (again && !this.edits.has(sheet) ? again() : this.swap(target, sheet)) : rewrite;
      this.wait(target, misses, redo);
    }
  }

  miss(hash: string, text?: boolean): void {
    if (this.gone.has(hash)) return;
    this.misses?.push(hash);
    if (text) {
      this.texts.add(hash);
      this.textMissed = true;
    }
  }

  edited(sheet: object): void {
    this.edits.add(sheet);
  }

  key(el: Element, name: string): object {
    let m = this.keys.get(el);
    if (!m) this.keys.set(el, (m = new Map()));
    let k = m.get(name);
    if (!k) m.set(name, (k = {}));
    return k;
  }

  reset(): void {
    this.first.clear();
    this.waiting.clear();
    this.waitingOf.clear();
    this.texts.clear();
    this.due.clear();
  }

  private wait(target: object, hashes: string[], again: () => void): void {
    for (const h of this.waitingOf.get(target) ?? []) {
      const m = this.waiting.get(h);
      m?.delete(target);
      if (m && !m.size) {
        this.waiting.delete(h);
        this.texts.delete(h);
      }
    }
    if (!hashes.length) {
      this.waitingOf.delete(target);
      return;
    }
    this.waitingOf.set(target, hashes);
    for (const h of hashes) {
      let m = this.waiting.get(h);
      if (!m) this.waiting.set(h, (m = new Map()));
      m.set(target, again);
    }
  }

  /** Points the rules of a sheet that use late assets at them (its other rules untouched). */
  private swap(target: object, owner: object): void {
    const sheet = (owner as HTMLStyleElement).sheet ?? (owner as CSSStyleSheet);
    if (!sheet?.cssRules) return;
    this.track(target, () => {
      const rules = sheet.cssRules;
      for (let i = 0; i < rules.length; i++) {
        const text = rules[i].cssText;
        if (!text.includes("dcast://a/")) continue;
        const next = text.replace(REF, (m) => {
          const url = this.assetUrls.get(m.slice(10));
          if (url === undefined) this.miss(m.slice(10));
          return url ?? m;
        });
        if (next === text) continue;
        try {
          sheet.deleteRule(i);
          sheet.insertRule(next, i);
        } catch {
          /* a rule the engine cannot re-insert keeps its old text */
        }
      }
    }, () => this.swap(target, owner));
  }

  /** An asset landed (the renderer's asset maps hold it). */
  arrived(hash: string): void {
    this.unasked.delete(hash);
    this.first.delete(hash);
    const m = this.waiting.get(hash);
    if (!m) return;
    this.waiting.delete(hash);
    this.texts.delete(hash);
    for (const [t, again] of m) this.due.set(t, again);
    if (!this.raf) {
      this.raf = requestAnimationFrame(() => {
        this.raf = 0;
        const due = [...this.due.values()];
        this.due.clear();
        this.redo(() => {
          for (const again of due) again();
        });
      });
    }
  }

  /** The server cannot supply this asset: stop waiting for it (a stylesheet text that is
   *  missing leaves its sheet empty, as a sheet that failed to load). */
  unavailable(hash: string): void {
    this.gone.add(hash);
    this.unasked.delete(hash);
    this.first.delete(hash);
    const m = this.waiting.get(hash);
    this.waiting.delete(hash);
    this.texts.delete(hash);
    for (const t of m?.keys() ?? []) {
      const rest = (this.waitingOf.get(t) ?? []).filter((h) => h !== hash);
      if (rest.length) this.waitingOf.set(t, rest);
      else this.waitingOf.delete(t);
    }
  }

  /** Assets the shown state uses that are not here: stylesheet texts first, then the fonts of
   *  the text in the viewport (the rest of the first paint), then the rest in the order the
   *  state uses them (document order). */
  missing(): string[] {
    return [...new Set([...this.texts, ...this.first, ...this.unasked, ...this.waiting.keys()])];
  }

  /** The server cannot supply it (`MISSING`). */
  isGone(hash: string): boolean {
    return this.gone.has(hash);
  }

  /** The document's first paint waits for bytes on the way, as the page's did: its stylesheet
   *  texts (render-blocking), and the fonts of the text it shows (an @font-face whose source is
   *  still a ref, not reported missing, of a family, weight and style that text in the
   *  viewport uses). A face no visible text uses fills in later, as a browser swaps fonts in. */
  holds(doc: Document): boolean {
    // Every ref the gate could wait on is requested (`missing()`, the WANT list).
    const texts = this.texts.size > 0;
    const faces: CSSFontFaceRule[] = [];
    for (const sh of doc.styleSheets) {
      let rules: CSSRuleList;
      try {
        rules = sh.cssRules;
      } catch {
        continue;
      }
      for (let i = 0; i < rules.length; i++) {
        const r = rules[i];
        if (r.constructor.name !== "CSSFontFaceRule") continue;
        const src = (r as CSSFontFaceRule).style.getPropertyValue("src");
        // From the state, not from arrival events: a ref whose bytes are here (they landed while
        // nothing was waiting, e.g. across a new document) is pointed at them now.
        if ([...src.matchAll(REF)].some((m) => this.assetUrls.has(m[0].slice(10)))) {
          const text = r.cssText.replace(REF, (m) => this.assetUrls.get(m.slice(10)) ?? m);
          try {
            sh.deleteRule(i);
            sh.insertRule(text, i);
          } catch {
            /* keeps its old text */
          }
        }
        for (const m of (rules[i] as CSSFontFaceRule).style.getPropertyValue("src").matchAll(REF)) {
          const h = m[0].slice(10);
          if (this.gone.has(h)) continue;
          if (faces.at(-1) !== rules[i]) faces.push(rules[i] as CSSFontFaceRule);
          // One nothing is bringing is asked for.
          if (!this.waiting.has(h)) this.unasked.add(h);
        }
      }
    }
    // The faces visible text uses are asked for first: the gate waits for those alone. While
    // stylesheets are on the way the layout is not yet the page's, so these are a best guess,
    // made again as each one lands: asked for now, the fonts follow the last stylesheet on the
    // link instead of starting a round trip after it.
    const shown = faces.length ? faces.filter(shownBy(visibleFonts(doc))) : [];
    this.first.clear();
    for (const r of shown) for (const m of r.style.getPropertyValue("src").matchAll(REF)) if (!this.gone.has(m[0].slice(10))) this.first.add(m[0].slice(10));
    return texts || shown.length > 0;
  }

  /** Fonts the gate waits for (see `holds`): asked for right after the stylesheet texts. */
  private first = new Set<string>();

  /** Refs the gate waits on that no write is waiting for (asked for with WANT). */
  private unasked = new Set<string>();

  /** Assets a held frame needs before it is applied: asked for (WANT) like gated refs. */
  need(hashes: Iterable<string>): void {
    for (const h of hashes) if (!this.gone.has(h)) this.unasked.add(h);
  }

  /** Diagnostics: a write waits for this asset. */
  isWaited(hash: string): boolean {
    return this.waiting.has(hash);
  }

  /** Stylesheet texts the shown state uses that are not here. */
  pendingTexts(): number {
    return this.texts.size;
  }
}

/**
 * Platform fonts that come as a subset first (domcast-stream's `subset`), then as larger ones or the
 * whole file, each drawing the same and more. The replica's `@font-face` rules keep the bytes
 * they were written with: changing one makes the browser load its sheet's faces anew, and text is
 * drawn in another font meanwhile. Newer bytes go on top of the rule as a loaded face of the
 * same descriptors, which takes the rule's place at once.
 */
export class FontSubsets {
  /** The newest bytes of each font that came as a subset (`v`: Infinity for the whole file). */
  private newest = new Map<string, { v: number; bytes: Uint8Array; url: string }>();
  /** Every blob URL a rule may have been written with, and its font. */
  private urls = new Map<string, string>();
  private over = new WeakMap<Document, Map<string, { v: number; face: FontFace }>>();

  /** The font's version here: undefined if it never came as a subset. */
  version(hash: string): number | undefined {
    return this.newest.get(hash)?.v;
  }

  put(hash: string, v: number, bytes: Uint8Array, url: string): void {
    this.newest.set(hash, { v, bytes, url });
    this.urls.set(url, hash);
  }

  /** Puts the newest bytes over the rules of `doc` written with older ones, and drops the faces
   *  whose rule is gone. A rule the viewer's own copy of the font serves (`local()`) stays. */
  async sync(doc: Document): Promise<void> {
    if (!this.urls.size) return;
    const have = this.over.get(doc) ?? new Map<string, { v: number; face: FontFace }>();
    const next = new Map<string, { v: number; face: FontFace }>();
    const add: Array<() => void> = [];
    const Face = (doc.defaultView as unknown as { FontFace: typeof FontFace }).FontFace;
    const work: Array<Promise<void>> = [];
    for (const sheet of doc.styleSheets) {
      let rules: CSSRuleList;
      try {
        rules = sheet.cssRules;
      } catch {
        continue;
      }
      for (const r of rules) {
        if (r.constructor.name !== "CSSFontFaceRule") continue;
        const d = (n: string): string => (r as CSSFontFaceRule).style.getPropertyValue(n);
        const src = d("src");
        const url = [...src.matchAll(/blob:[^"')]+/g)].map((m) => m[0]).find((u) => this.urls.has(u));
        if (!url) continue;
        const hash = this.urls.get(url)!;
        const now = this.newest.get(hash)!;
        const desc = { weight: d("font-weight") || "normal", style: d("font-style") || "normal", stretch: d("font-stretch") || "normal", unicodeRange: d("unicode-range") || "U+0-10FFFF" };
        const family = d("font-family");
        const key = [hash, family, ...Object.values(desc)].join("|");
        const cur = have.get(key);
        if (cur?.v === now.v) next.set(key, cur);
        else if (cur || url !== now.url) {
          const local = src.match(/local\((?:"[^"]*"|'[^']*'|[^)]*)\)/)?.[0];
          const put = (): void => {
            const face = new Face(family.replace(/^["']|["']$/g, ""), now.bytes as BufferSource, desc);
            add.push(() => doc.fonts.add(face));
            next.set(key, { v: now.v, face });
          };
          if (cur || !local) put();
          else work.push(new Face("dc-local", local).load().then(() => {}, put));
        }
      }
    }
    if (work.length) await Promise.all(work);
    for (const f of add) f();
    for (const [k, o] of have) if (next.get(k) !== o) doc.fonts.delete(o.face);
    this.over.set(doc, next);
  }

  dispose(): void {
    for (const u of this.urls.keys()) URL.revokeObjectURL(u);
  }
}
