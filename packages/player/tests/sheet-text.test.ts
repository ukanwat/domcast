import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { decodeDcastBuffer } from "../src/decode";
import { LateAssets } from "../src/live-assets";
import { mountPlayer } from "../src/player";
import type { DcastDocument, DcastEvent, DomNode } from "../src/types";
import { encodeDcast, installBlobUrlMocks, makeDoc, makeFrame } from "./helpers";

// Stylesheet text stored as `text/css` assets (SCHEMA.md §3.1).

const head: DomNode = [3, "head", {}, [[30, "style", {}, [[31, "#t", "h1{color:red}"], [32, "#t", "p{margin:0}"]]]]];
const body: DomNode = [4, "body", {}, [[6, "h1", { id: "title" }, [[7, "#t", "Hi"]]]]];

function inlineDoc(): DcastDocument {
  const frame = makeFrame({
    sheets: [{ id: 1, css: "body{color:#111}" }],
    tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [head, body]]]],
  });
  const events: DcastEvent[] = [
    [0, "kf", { epoch: 0, frame }],
    [100, "mut", { epoch: 0, add: [{ p: 3, prev: 30, n: [40, "style", {}, [[41, "#t", "a{b:c}"]]] }] }],
    [200, "mut", { epoch: 0, txt: [[31, "h1{color:blue}"]] }],
    [300, "mut", { epoch: 0, add: [{ p: 40, prev: 41, n: [42, "#t", "i{j:k}"] }] }],
    [400, "css", { epoch: 0, op: "replace", sheetId: 1, css: "body{color:#222}" }],
    [500, "css", { epoch: 0, op: "insert", sheetId: 1, idx: 0, rule: "em{color:green}" }],
    [600, "mut", { epoch: 0, rem: [32] }],
  ];
  return makeDoc({ events, meta: { ...makeDoc().meta, durationMs: 600 } });
}

/** The same document with every stylesheet text stored as a `text/css` asset. */
function externalized(doc: DcastDocument): { doc: DcastDocument; bytes: Record<string, Uint8Array> } {
  const out: DcastDocument = JSON.parse(JSON.stringify(doc));
  const bytes: Record<string, Uint8Array> = {};
  const hashes = new Map<string, string>();
  const ref = (text: string): string => {
    if (!text) return text;
    let h = hashes.get(text);
    if (!h) {
      h = (hashes.size + 1).toString(16).padStart(16, "0");
      hashes.set(text, h);
      bytes[h] = new TextEncoder().encode(text);
      out.assets[h] = { off: 0, len: 0, mime: "text/css" };
    }
    return `dcast://a/${h}`;
  };
  const styleTexts = new Set<number>();
  const visit = (n: DomNode, inStyle: boolean): void => {
    if (n[1] === "#t" && inStyle) {
      styleTexts.add(n[0]);
      (n as [number, "#t", string])[2] = ref(n[2] as string);
    } else if (!n[1].startsWith("#") || n[1] === "#doc") {
      for (const c of (n[3] as DomNode[] | undefined) ?? []) visit(c, n[1] === "style");
    }
  };
  const styles = new Set<number>([30, 40]);
  for (const e of out.events) {
    if (e[1] === "kf") {
      for (const s of e[2].frame.sheets) s.css = ref(s.css);
      visit(e[2].frame.tree, false);
    } else if (e[1] === "mut") {
      for (const a of e[2].add ?? []) visit(a.n, styles.has(a.p));
      for (const t of e[2].txt ?? []) if (styleTexts.has(t[0])) t[1] = ref(t[1]);
    } else if (e[1] === "css" && e[2].css) e[2].css = ref(e[2].css);
  }
  return { doc: out, bytes };
}

describe("stylesheet text as text/css assets", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;
  const mounts: HTMLElement[] = [];
  const mount = (): HTMLElement => {
    const el = document.createElement("div");
    document.body.appendChild(el);
    mounts.push(el);
    return el;
  };
  const html = (el: HTMLElement): string => {
    const d = el.querySelector("iframe:last-of-type")!.contentDocument!;
    const rules = [...d.querySelectorAll("style")].map((s) => [...(s.sheet?.cssRules ?? [])].map((r) => r.cssText).join(" "));
    return d.documentElement.outerHTML + "\n" + rules.join("\n");
  };

  beforeEach(() => {
    blobMock = installBlobUrlMocks();
  });
  afterEach(() => {
    for (const m of mounts.splice(0)) m.remove();
    blobMock.restore();
    vi.restoreAllMocks();
  });

  it("a file replays identically whether its stylesheet text is inline or assets", async () => {
    const inline = inlineDoc();
    const ext = externalized(inline);
    expect(JSON.stringify(ext.doc)).not.toContain("color:red");
    const a = await mountPlayer(mount(), { src: inline }, await decodeDcastBuffer(encodeDcast(inline)));
    const bEl = mount();
    const b = await mountPlayer(bEl, { src: ext.doc }, await decodeDcastBuffer(encodeDcast(ext.doc, ext.bytes)));
    const aEl = mounts[0];
    for (const t of [0, 100, 200, 300, 400, 500, 600, 250, 0]) {
      await a.seek(t);
      await b.seek(t);
      expect(html(bEl)).toBe(html(aEl));
    }
    expect(html(aEl)).toContain("h1{color:red}");
    await a.seek(600);
    expect(html(aEl)).toContain("h1{color:blue}");
    expect(html(aEl)).not.toContain("p{margin:0}");
  });

  it("assets stored gzip-encoded (enc) replay the same as identity", async () => {
    const { gzipSync } = await import("node:zlib");
    const inline = inlineDoc();
    const ext = externalized(inline);
    const gz: DcastDocument = JSON.parse(JSON.stringify(ext.doc));
    const gzBytes: Record<string, Uint8Array> = {};
    for (const [h, b] of Object.entries(ext.bytes)) {
      gzBytes[h] = new Uint8Array(gzipSync(b));
      gz.assets[h] = { off: 0, len: 0, mime: "text/css", enc: "gzip" };
    }
    const aEl = mount();
    const a = await mountPlayer(aEl, { src: inline }, await decodeDcastBuffer(encodeDcast(inline)));
    const bEl = mount();
    const b = await mountPlayer(bEl, { src: gz }, await decodeDcastBuffer(encodeDcast(gz, gzBytes)));
    for (const t of [0, 300, 600]) {
      await a.seek(t);
      await b.seek(t);
      expect(html(bEl)).toBe(html(aEl));
    }
  });

  it("a stylesheet text that arrives after its state is applied when it lands", async () => {
    const ext = externalized(inlineDoc());
    const decoded = await decodeDcastBuffer(encodeDcast(ext.doc, ext.bytes));
    const texts = decoded.cssTexts!;
    const late = [...texts.entries()].find(([, t]) => t === "h1{color:red}")![0];
    const text = texts.get(late)!;
    texts.delete(late);
    const el = mount();
    const tracker = new LateAssets(decoded.assetUrls);
    await mountPlayer(el, { src: ext.doc, tracker }, decoded);
    expect(tracker.pendingTexts()).toBe(1);
    expect(tracker.missing()).toEqual([late]);
    expect(html(el)).not.toContain("color:red");
    expect(html(el)).toContain("p{margin:0}");

    texts.set(late, text);
    tracker.arrived(late);
    await new Promise((r) => setTimeout(r, 50));
    expect(html(el)).toContain("h1{color:red}");
    expect(tracker.pendingTexts()).toBe(0);
    expect(tracker.missing()).toEqual([]);
  });

  it("a later write to the same text cancels the wait for the old one", async () => {
    const ext = externalized(inlineDoc());
    const decoded = await decodeDcastBuffer(encodeDcast(ext.doc, ext.bytes));
    const texts = decoded.cssTexts!;
    const late = [...texts.entries()].find(([, t]) => t === "h1{color:red}")![0];
    texts.delete(late);
    const el = mount();
    const tracker = new LateAssets(decoded.assetUrls);
    const p = await mountPlayer(el, { src: ext.doc, tracker }, decoded);
    await p.seek(200); // the text is now h1{color:blue}, which is here
    expect(tracker.missing()).toEqual([]);
    texts.set(late, "h1{color:red}");
    tracker.arrived(late);
    await new Promise((r) => setTimeout(r, 50));
    expect(html(el)).toContain("h1{color:blue}");
    expect(html(el)).not.toContain("color:red");
  });

  it("a late image in a sheet whose rules were edited is swapped in, keeping the edits", async () => {
    const img = "00000000000000e1";
    const frame = makeFrame({
      sheets: [{ id: 1, css: `body{background:url(dcast://a/${img})}` }],
      tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, []], body]]]],
    });
    const doc = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame }],
        [100, "css", { epoch: 0, op: "insert", sheetId: 1, idx: 1, rule: "em{color:green}" }],
      ],
      meta: { ...makeDoc().meta, durationMs: 100 },
    });
    const decoded = await decodeDcastBuffer(encodeDcast(doc));
    const tracker = new LateAssets(decoded.assetUrls);
    const el = mount();
    const p = await mountPlayer(el, { src: doc, tracker }, decoded);
    await p.seek(100);
    expect(tracker.missing()).toEqual([img]);
    expect(tracker.pendingTexts()).toBe(0);
    decoded.assetUrls.set(img, "blob:late-image");
    tracker.arrived(img);
    await new Promise((r) => setTimeout(r, 50));
    expect(html(el)).toContain("body {background: url(blob:late-image);} em {color: green;}");
    expect(tracker.missing()).toEqual([]);
  });

  it("a stylesheet's font that lands after the stylesheet is resolved too (inputs rebuilt in turn)", async () => {
    const cssHash = "00000000000000c1", font = "00000000000000f1";
    const frame = makeFrame({
      sheets: [],
      tree: [0, "#doc", {}, [[1, "#d", "html"], [2, "html", {}, [[3, "head", {}, [[4, "style", {}, [[5, "#t", `dcast://a/${cssHash}`]]]]], body]]]],
    });
    const doc = makeDoc({ events: [[0, "kf", { epoch: 0, frame }]] });
    const decoded = await decodeDcastBuffer(encodeDcast(doc));
    const tracker = new LateAssets(decoded.assetUrls);
    const el = mount();
    await mountPlayer(el, { src: doc, tracker }, decoded);
    const styleText = () => el.querySelector("iframe:last-of-type")!.contentDocument!.querySelector("style:not([data-dc-base])")!.textContent;
    expect(styleText()).toBe("");
    // The stylesheet lands first; its font is still on the way.
    decoded.cssTexts!.set(cssHash, `@font-face{font-family:X;src:url(dcast://a/${font})}h1{font-family:X}`);
    tracker.arrived(cssHash);
    await new Promise((r) => setTimeout(r, 50));
    expect(styleText()).toContain(`dcast://a/${font}`);
    expect(tracker.missing()).toEqual([font]);
    // Then the font.
    decoded.assetUrls.set(font, "blob:late-font");
    tracker.arrived(font);
    await new Promise((r) => setTimeout(r, 50));
    expect(styleText()).toContain("blob:late-font");
    expect(tracker.missing()).toEqual([]);
  });

  it("a font whose bytes are here though nothing waited (a new document came between) does not hold the gate", () => {
    const font = "00000000000000f2";
    const d = document;
    const st = d.createElement("style");
    st.textContent = `@font-face{font-family:X;src:url(dcast://a/${font})}`;
    d.head.append(st);
    onTestFinished(() => st.remove());
    const urls = new Map<string, string>([[font, "blob:here"]]);
    const t = new LateAssets(urls);
    expect(t.holds([d])).toBe(false);
    expect([...st.sheet!.cssRules].map((r) => r.cssText).join("")).toContain("blob:here");
    expect(t.missing()).toEqual([]);
  });
});
