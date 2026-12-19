import type { AssetTracker } from "./types";

const REF = /dcast:\/\/a\/[0-9a-f]{16,64}/g;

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
        for (const again of due) again();
      });
    }
  }

  /** The server cannot supply this asset: stop waiting for it (a stylesheet text that is
   *  missing leaves its sheet empty, as a sheet that failed to load). */
  unavailable(hash: string): void {
    this.gone.add(hash);
    this.unasked.delete(hash);
    const m = this.waiting.get(hash);
    this.waiting.delete(hash);
    this.texts.delete(hash);
    for (const t of m?.keys() ?? []) {
      const rest = (this.waitingOf.get(t) ?? []).filter((h) => h !== hash);
      if (rest.length) this.waitingOf.set(t, rest);
      else this.waitingOf.delete(t);
    }
  }

  /** Assets the shown state uses that are not here: stylesheet texts first, then the rest in
   *  the order the state uses them (document order). */
  missing(): string[] {
    return [...new Set([...this.texts, ...this.unasked, ...this.waiting.keys()])];
  }

  /** The server cannot supply it (`MISSING`). */
  isGone(hash: string): boolean {
    return this.gone.has(hash);
  }

  /** The document's layout waits for bytes on the way: stylesheet texts, or fonts (an
   *  @font-face whose source is still a ref, not reported missing). */
  holds(doc: Document): boolean {
    // One rule for every ref the gate waits on (stylesheet texts, fonts): it is requested.
    // `missing()` (the WANT list) lists them all, the gated ones first.
    let hold = this.texts.size > 0;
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
          hold = true;
          // Every ref the gate waits on is requested: one nothing is bringing is asked for.
          if (!this.waiting.has(h)) this.unasked.add(h);
        }
      }
    }
    return hold;
  }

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
