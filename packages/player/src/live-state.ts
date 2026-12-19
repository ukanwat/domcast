import type { DcastEvent, DcastViewport, DomNode, FrameSnapshot, InputState, MutAdd, MutPayload, StyleSheetRecord } from "./types";

/** A node of the viewer's copy of the tree: the node itself, its parent and its children's ids. */
interface VNode {
  n: DomNode;
  p: number;
  kids: number[];
}

/** Children of a node (elements and the document at [3], shadow roots at [4]). */
const kidsOf = (n: DomNode): DomNode[] =>
  ((n[1] === "#s" ? n[4] : n[1][0] === "#" && n[1] !== "#doc" ? undefined : n[3]) as DomNode[] | undefined) || [];
const attrsOf = (n: DomNode): Record<string, string> => (n[1][0] === "#" ? {} : (n[2] as Record<string, string> | undefined) || {});
const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

/**
 * The state of the document this viewer shows, as the stream has said it: the tree by id (the
 * last keyframe and the mutations since), input values, scroll, top layer and the engine state
 * that mutations carry. A keyframe of the same document becomes the events that turn the replica
 * into it (`asEvents`), so it is updated in place: every node with the same id is the same DOM
 * node, and what the viewer does locally (focus, caret, selection, typed text, hover) stays on it.
 * Stylesheets whose text changed become `replace`s, new ones `add`s. Only what events cannot say
 * (url, viewport, color scheme, a removed or reordered stylesheet, scrollbars, a moved shadow
 * root or a doctype) makes the keyframe a rebuild. The rule is general: a keyframe is
 * state, and state the replica already shows is patched, never re-created.
 */
export class LiveState {
  #epoch = -1;
  #frame: FrameSnapshot | null = null;
  #url = "";
  #vp: DcastViewport | null = null;
  /** Sheets in order, with their text as last said (null: edited rule by rule since). */
  #sheets: { r: StyleSheetRecord; css: string | null }[] = [];
  #adopted = "";
  #nodes = new Map<number, VNode>();
  #inputs = new Map<number, InputState>();
  #scroll: [number, number] = [0, 0];
  #top = "";
  #sizes = new Set<number>();
  #anims = new Set<string>();

  #index(n: DomNode, p: number): void {
    const kids = kidsOf(n);
    this.#nodes.set(n[0], { n, p, kids: kids.map((k) => k[0]) });
    for (const k of kids) this.#index(k, n[0]);
  }

  #drop(id: number): void {
    const v = this.#nodes.get(id);
    if (!v) return;
    this.#nodes.delete(id);
    for (const k of v.kids) this.#drop(k);
  }

  #detach(id: number): void {
    const v = this.#nodes.get(id);
    const parent = v && this.#nodes.get(v.p);
    if (parent) parent.kids = parent.kids.filter((k) => k !== id);
    this.#drop(id);
  }

  #load(epoch: number, f: FrameSnapshot): void {
    this.#epoch = epoch;
    this.#frame = f;
    this.#url = f.url;
    this.#vp = f.vp;
    this.#sheets = (f.sheets || []).map((r) => ({ r, css: r.css }));
    this.#adopted = JSON.stringify(f.adoptedSheets || []);
    this.#nodes.clear();
    this.#index(f.tree, -1);
    this.#inputs = new Map((f.inputs || []).map((i) => [i.id, i]));
    this.#scroll = [f.scroll[0], f.scroll[1]];
    this.#top = JSON.stringify(f.topLayer || []);
    this.#sizes = new Set((f.sizes || []).map((s) => s[0]));
    this.#anims = new Set((f.anims || []).map((a) => `${a[0]} ${a[1]}`));
  }

  /** Follow an event the replica applies. */
  apply(e: DcastEvent): void {
    const [, code, p] = e;
    if (code === "kf") return this.#load(p.epoch, p.frame);
    if ("epoch" in p && p.epoch !== this.#epoch) return;
    if (code === "mut") {
      for (const id of p.rem || []) this.#detach(id);
      for (const a of p.add || []) this.#add(a);
      for (const [id, text] of p.txt || []) {
        const v = this.#nodes.get(id);
        if (v) v.n = [v.n[0], v.n[1], text] as DomNode;
      }
      for (const [id, name, val] of p.attr || []) {
        const v = this.#nodes.get(id);
        if (!v || v.n[1][0] === "#") continue;
        const attrs = { ...attrsOf(v.n) };
        if (val === null) delete attrs[name];
        else attrs[name] = val;
        v.n = [v.n[0], v.n[1], attrs, undefined, v.n[4]] as DomNode;
      }
      if (p.top) this.#top = JSON.stringify(p.top);
      for (const [id, wh] of p.size || []) wh ? this.#sizes.add(id) : this.#sizes.delete(id);
      for (const [id, name, a] of p.anim || []) a ? this.#anims.add(`${id} ${name}`) : this.#anims.delete(`${id} ${name}`);
    } else if (code === "inp") this.#inputs.set(p.id, { id: p.id, val: p.val, chk: p.chk, sel: p.sel });
    else if (code === "scr" && p.id === 0) this.#scroll = [p.x, p.y];
    else if (code === "nav" && p.kind === "spa") this.#url = p.url;
    else if (code === "vp") this.#vp = p;
    else if (code === "css") {
      const sh = this.#sheets.find((x) => x.r.id === p.sheetId);
      if (p.op === "add" && p.sheetId !== undefined) this.#sheets.push({ r: { id: p.sheetId, css: "" }, css: p.css || "" });
      else if (p.op === "replace" && sh) sh.css = p.css || "";
      else if ((p.op === "insert" || p.op === "delete") && sh) sh.css = null;
      else if (p.op === "adopted") this.#adopted = p.ownerId ? "?" : JSON.stringify(p.sheetIds || []);
    }
  }

  /** The renderer's add: a node id that exists moves; `prev` null is first, unknown is last. */
  #add(a: MutAdd): void {
    const parent = this.#nodes.get(a.p);
    if (!parent) return;
    this.#detach(a.n[0]);
    let at = a.prev === null ? 0 : parent.kids.length;
    if (typeof a.prev === "number") {
      const i = parent.kids.indexOf(a.prev);
      if (i >= 0) at = i + 1;
    }
    parent.kids.splice(at, 0, a.n[0]);
    this.#index(a.n, a.p);
  }

  /**
   * The events that turn the replica into keyframe `kf` of the document it shows, or null when
   * it is another document or differs in what events cannot say. On success the state is the
   * keyframe's.
   */
  asEvents(kf: DcastEvent): DcastEvent[] | null {
    const [t, , { epoch, frame: f }] = kf as [number, "kf", { epoch: number; frame: FrameSnapshot }];
    const o = this.#frame;
    // Stylesheets: the same ones in the same order (new ones after them) with the same flags.
    const flags = (r: StyleSheetRecord) => [r.id, r.media, r.disabled, r.adopted];
    const sheets = f.sheets || [];
    if (
      !o ||
      epoch !== this.#epoch ||
      f.url !== this.#url ||
      JSON.stringify(f.adoptedSheets || []) !== this.#adopted ||
      sheets.length < this.#sheets.length ||
      this.#sheets.some((x, i) => !same(flags(sheets[i]), flags({ ...x.r, id: x.r.id }))) ||
      !same([f.vp, f.colorScheme, f.scrollbar, f.scrollbars], [this.#vp, o.colorScheme, o.scrollbar, o.scrollbars])
    )
      return null;
    const css: DcastEvent[] = sheets.flatMap((r, i): DcastEvent[] => {
      const known = this.#sheets[i];
      if (!known) return r.adopted ? [] : [[t, "css", { epoch, op: "add", sheetId: r.id, css: r.css }] as DcastEvent];
      return known.css === r.css ? [] : [[t, "css", { epoch, op: "replace", sheetId: r.id, css: r.css }] as DcastEvent];
    });
    if (sheets.slice(this.#sheets.length).some((r) => r.adopted)) return null;
    const m: MutPayload & { add: MutAdd[]; rem: number[]; txt: [number, string][]; attr: [number, string, string | null][] } = { epoch, add: [], rem: [], txt: [], attr: [] };
    if (f.tree[0] !== o.tree[0] || !this.#diff(f.tree, -1, m)) return null;
    if (JSON.stringify(f.topLayer || []) !== this.#top) m.top = f.topLayer || [];
    m.size = (f.sizes || []).map(([id, w, h]): [number, [number, number] | null] => [id, [w, h]]);
    for (const id of this.#sizes) if (!(f.sizes || []).some((s) => s[0] === id)) m.size.push([id, null]);
    m.anim = (f.anims || []).map(([id, name, s, r]): [number, string, [number, number] | null] => [id, name, [s, r]]);
    for (const k of this.#anims) {
      const [id, name] = [+k.slice(0, k.indexOf(" ")), k.slice(k.indexOf(" ") + 1)];
      if (!(f.anims || []).some((a) => a[0] === id && a[1] === name)) m.anim.push([id, name, null]);
    }
    m.tr = f.trans || [];
    m.vstyle = f.vstyle || [];
    const out: DcastEvent[] = [...css, [t, "mut", m] as DcastEvent];
    for (const i of f.inputs || []) if (!same(i, this.#inputs.get(i.id))) out.push([t, "inp", { epoch, ...i }] as DcastEvent);
    if (f.scroll[0] !== this.#scroll[0] || f.scroll[1] !== this.#scroll[1]) out.push([t, "scr", { epoch, id: 0, x: f.scroll[0], y: f.scroll[1] }] as DcastEvent);
    this.#load(epoch, f);
    return out;
  }

  /** Patch node `n` (kept: same id, kind and parent) into `m`; false when only a rebuild can. */
  #diff(n: DomNode, p: number, m: { add: MutAdd[]; rem: number[]; txt: [number, string][]; attr: [number, string, string | null][] }): boolean {
    const id = n[0];
    const v = this.#nodes.get(id)!;
    const kind = n[1];
    if (kind === "#d" || kind === "#s") {
      if (!same(n.slice(0, 4), v.n.slice(0, 4))) return false;
    } else if (kind === "#t" || kind === "#c") {
      if (n[2] !== v.n[2]) m.txt.push([id, n[2] as string]);
      return true;
    } else if (kind === "#f") {
      if (!same(n, v.n)) m.add.push({ p, n });
      return true;
    } else if (kind !== "#doc") {
      if (n[4] !== v.n[4]) return false;
      const [a, b] = [attrsOf(n), attrsOf(v.n)];
      for (const k in a) if (a[k] !== b[k]) m.attr.push([id, k, a[k]]);
      for (const k in b) if (!(k in a)) m.attr.push([id, k, null]);
    }
    // Children: those kept in order are patched, the rest removed or added in place.
    const kids = kidsOf(n);
    const kindOf = (k: number): string | undefined => this.#nodes.get(k)?.n[1];
    let j = 0;
    const kept = new Set<number>();
    for (const k of kids) {
      const at = v.kids.indexOf(k[0], j);
      if (at >= 0 && kindOf(k[0]) === k[1]) {
        kept.add(k[0]);
        j = at + 1;
      }
    }
    for (const k of v.kids) {
      if (kept.has(k)) continue;
      // A shadow root cannot leave its host or move.
      if (kindOf(k) === "#s") return false;
      m.rem.push(k);
    }
    let prev: number | null = null;
    for (const k of kids) {
      if (kept.has(k[0])) {
        if (!this.#diff(k, id, m)) return false;
      } else {
        if (k[1] === "#s" || k[1] === "#d") return false;
        m.add.push({ p: id, prev, n: k });
      }
      prev = k[0];
    }
    return true;
  }
}
