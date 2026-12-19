import { afterEach, describe, expect, it, vi } from "vitest";
import { createCapture } from "../src/index.js";
import type { DcastEvent, DomNode, DomcastBridgeWindow, MutPayload } from "../src/index.js";

/**
 * Minimal deterministic DOM replayer for verifying that emitted `kf` + `mut`
 * events reconstruct the EXACT live DOM tree (including moves/reorders!).
 */
function replayDom(events: DcastEvent[]): {
  nodes: Map<number, { tag: string; text?: string; attrs: Record<string, string>; children: number[] }>;
  parents: Map<number, number>;
  rootId: number;
} {
  const nodes = new Map<number, { tag: string; text?: string; attrs: Record<string, string>; children: number[] }>();
  const parents = new Map<number, number>();
  let rootId = 0;

  const insertTuple = (n: DomNode, parentId: number | null, prevId?: number | null) => {
    const id = n[0];
    const tag = n[1];
    if (tag === "#d" || tag === "#t" || tag === "#c") {
      nodes.set(id, { tag, text: n[2] as string, attrs: {}, children: [] });
    } else if (tag === "#s") {
      nodes.set(id, { tag, attrs: {}, children: [] });
      for (const c of (n[4] as DomNode[] | undefined) ?? []) insertTuple(c, id, undefined);
    } else if (tag === "#f") {
      nodes.set(id, { tag, attrs: {}, children: [] });
    } else {
      const attrs = { ...((n[2] as Record<string, string> | undefined) ?? {}) };
      nodes.set(id, { tag, attrs, children: [] });
      for (const c of (n[3] as DomNode[] | undefined) ?? []) insertTuple(c, id, undefined);
    }

    if (parentId !== null) {
      const p = nodes.get(parentId);
      if (p) {
        if (prevId === null) {
          p.children.unshift(id);
        } else if (prevId !== undefined) {
          const idx = p.children.indexOf(prevId);
          p.children.splice(idx >= 0 ? idx + 1 : p.children.length, 0, id);
        } else {
          p.children.push(id);
        }
        parents.set(id, parentId);
      }
    }
  };

  for (const [, code, payload] of events) {
    if (code === "kf") {
      nodes.clear();
      parents.clear();
      rootId = payload.frame.tree[0];
      insertTuple(payload.frame.tree, null);
    } else if (code === "mut") {
      const m = payload as MutPayload;
      for (const id of m.rem ?? []) {
        const pid = parents.get(id);
        if (pid !== undefined) {
          const p = nodes.get(pid);
          if (p) p.children = p.children.filter((c) => c !== id);
          parents.delete(id);
        }
      }
      for (const entry of m.add ?? []) {
        insertTuple(entry.n, entry.p, entry.prev);
      }
      for (const [id, text] of m.txt ?? []) {
        const node = nodes.get(id);
        if (node) node.text = text;
      }
      for (const [id, name, val] of m.attr ?? []) {
        const node = nodes.get(id);
        if (node) {
          if (val === null) delete node.attrs[name];
          else node.attrs[name] = val;
        }
      }
    }
  }

  return { nodes, parents, rootId };
}

function tickMicrotask(): Promise<void> {
  return Promise.resolve().then(() => Promise.resolve());
}

describe("createCapture", () => {
  afterEach(() => {
    vi.useRealTimers();
    const w = window as DomcastBridgeWindow;
    delete w.__domcastEmit;
    delete w.__domcastAsset;
  });

  it("coalesces MutationObserver add, remove, move/reorder, text, and attribute changes accurately", async () => {
    document.body.innerHTML = `<ul id="list"><li id="a">A</li><li id="b">B</li><li id="c">C</li></ul><div id="bin"></div>`;

    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    const list = document.getElementById("list")!;
    const bin = document.getElementById("bin")!;
    const a = document.getElementById("a")!;
    const b = document.getElementById("b")!;
    const c = document.getElementById("c")!;

    // 1. Add + remove transient node (net no-op)
    const transient = document.createElement("li");
    transient.id = "tmp";
    list.appendChild(transient);
    transient.remove();

    // 2. Reorder within same parent: [a, b, c] -> [c, a, b]
    list.insertBefore(c, a);

    // 3. Add a new item at the end
    const d = document.createElement("li");
    d.id = "d";
    d.textContent = "D";
    list.appendChild(d);

    // 4. Text & attribute mutation
    a.firstChild!.nodeValue = "A-updated";
    a.setAttribute("data-active", "true");
    a.setAttribute("onclick", "alert(1)"); // must be stripped!

    await tickMicrotask();
    cap.flush();

    // Replay and verify exact DOM state
    let state = replayDom(cap.getEvents());
    const findById = (attrId: string) =>
      [...state.nodes.entries()].find(([, v]) => v.attrs.id === attrId);

    const listEntry = findById("list")!;
    const childIds = listEntry[1].children.map((cid) => state.nodes.get(cid)!.attrs.id);
    expect(childIds).toEqual(["c", "a", "b", "d"]);

    const aEntry = findById("a")!;
    expect(aEntry[1].attrs["data-active"]).toBe("true");
    expect(aEntry[1].attrs["onclick"]).toBeUndefined();
    const aText = state.nodes.get(aEntry[1].children[0]!)!;
    expect(aText.text).toBe("A-updated");

    // 5. Reparent node `b` from #list into #bin — must keep same node ID!
    const bIdBefore = findById("b")![0];
    bin.appendChild(b);

    await tickMicrotask();
    cap.flush();

    state = replayDom(cap.getEvents());
    const listAfter = findById("list")![1].children.map((cid) => state.nodes.get(cid)!.attrs.id);
    const binAfter = findById("bin")![1].children.map((cid) => state.nodes.get(cid)!.attrs.id);
    expect(listAfter).toEqual(["c", "a", "d"]);
    expect(binAfter).toEqual(["b"]);
    expect(findById("b")![0]).toBe(bIdBefore);

    // 6. Permanent removal
    d.remove();
    await tickMicrotask();
    cap.flush();

    state = replayDom(cap.getEvents());
    expect(findById("list")![1].children.map((cid) => state.nodes.get(cid)!.attrs.id)).toEqual([
      "c",
      "a",
    ]);

    cap.stop();
  });

  it("masks password value attribute mutations and live input events", async () => {
    document.body.innerHTML = `<input id="pw" type="password" value="init">`;
    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    const pw = document.getElementById("pw") as HTMLInputElement;
    pw.setAttribute("value", "secret-attr");
    pw.value = "secret-typed";
    pw.dispatchEvent(new Event("input", { bubbles: true }));

    await tickMicrotask();
    cap.flush();

    const json = JSON.stringify(cap.exportJson());
    expect(json).not.toContain("secret-attr");
    expect(json).not.toContain("secret-typed");

    const inpEvents = cap.getEvents().filter((e) => e[1] === "inp");
    expect(inpEvents.length).toBe(1);
    expect((inpEvents[0]![2] as { val?: string }).val).toBe("••••");

    cap.stop();
  });

  it("captures pointer click selector/label/hover chain, SPA nav, and CSSOM hooks", () => {
    document.body.innerHTML = `<div id="card"><button id="save-btn" aria-label="Save changes">Save</button></div>`;
    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    const btn = document.getElementById("save-btn")!;
    btn.dispatchEvent(
      new MouseEvent("click", { clientX: 120, clientY: 240, bubbles: true })
    );

    const clickEv = cap.getEvents().find((e) => e[1] === "ptr" && e[2].k === "c");
    expect(clickEv).toBeDefined();
    expect(clickEv![2]).toMatchObject({
      k: "c",
      x: 120,
      y: 240,
      sel: "#save-btn",
      label: "Save changes",
    });
    expect((clickEv![2] as { hover?: number[] }).hover?.length).toBeGreaterThanOrEqual(2);

    // SPA navigation
    history.pushState({}, "", "/settings");
    const navEv = cap.getEvents().find((e) => e[1] === "nav" && e[2].kind === "spa");
    expect(navEv).toBeDefined();
    expect((navEv![2] as { url: string }).url).toContain("/settings");

    // Reset URL
    history.replaceState({}, "", "/");
    cap.stop();
  });

  it("hooks CSSStyleSheet.insertRule/deleteRule/replaceSync and restores on stop", () => {
    document.head.innerHTML = `<style id="dyn">.box { color: black; }</style>`;
    const styleEl = document.getElementById("dyn") as HTMLStyleElement;
    const sheet = styleEl.sheet!;
    const origInsert = CSSStyleSheet.prototype.insertRule;

    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    expect(CSSStyleSheet.prototype.insertRule).not.toBe(origInsert);
    sheet.insertRule(".box:hover { color: red; }", 1);
    sheet.deleteRule(0);

    const cssEvents = cap.getEvents().filter((e) => e[1] === "css");
    expect(cssEvents.length).toBeGreaterThanOrEqual(2);
    expect(cssEvents[0]![2]).toMatchObject({ op: "insert", idx: 1 });
    expect((cssEvents[0]![2] as { rule?: string }).rule).toContain(".box.dc-hover");
    expect(cssEvents[1]![2]).toMatchObject({ op: "delete", idx: 0 });

    cap.stop();
    expect(CSSStyleSheet.prototype.insertRule).toBe(origInsert);
  });

  it("supports rolling buffer, mark(), periodic keyframes, and exportJson()", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(1_000_000);
    document.body.innerHTML = `<div id="counter">0</div>`;

    const cap = createCapture({
      rollingMs: 5000,
      keyframeIntervalMs: 2000,
      keyframeMutationThreshold: 5,
      canvasFps: 0,
    });
    cap.start();

    const counter = document.getElementById("counter")!;
    cap.mark("start", { step: 1 }, { label: "Start" });

    // Advance 3s -> emits new keyframe at t=3000
    vi.advanceTimersByTime(3000);
    counter.textContent = "1";
    await tickMicrotask();
    cap.flush();
    cap.mark("mid", { step: 2 });

    // Advance another 5s (total t=8000, cutoff=3000 -> keeps kf at t=3000 and later!)
    vi.advanceTimersByTime(5000);
    counter.textContent = "2";
    await tickMicrotask();
    cap.flush();
    cap.mark("end", { step: 3 });

    const doc = cap.exportJson();
    expect(doc.v).toBe(1);
    expect(doc.meta.generator).toBe("domcast/1.0.0");
    // Normalized from t=0
    expect(doc.events[0]![0]).toBe(0);
    // First retained event after rolling prune MUST be a keyframe!
    expect(doc.events[0]![1]).toBe("kf");
    // Monotonically non-decreasing timestamps
    for (let i = 1; i < doc.events.length; i++) {
      expect(doc.events[i]![0]).toBeGreaterThanOrEqual(doc.events[i - 1]![0]);
    }
    // Earlier mark ("start" at t=0) was pruned; "end" retained
    expect(doc.meta.markers?.some((m) => m.name === "end")).toBe(true);
    expect(doc.meta.markers?.some((m) => m.name === "start")).toBe(false);

    // Verify mutation threshold triggers a fresh keyframe
    const kfBefore = cap.getEvents().filter((e) => e[1] === "kf").length;
    for (let i = 0; i < 6; i++) {
      counter.setAttribute(`data-k${i}`, String(i));
    }
    await tickMicrotask();
    cap.flush();
    const kfAfter = cap.getEvents().filter((e) => e[1] === "kf").length;
    expect(kfAfter).toBeGreaterThan(kfBefore);

    cap.stop();
  });

  it("bridges events and assets to window.__domcastEmit and window.__domcastAsset", () => {
    document.body.innerHTML = `<img src="https://example.com/pic.png">`;
    const emitted: DcastEvent[] = [];
    const seenAssets: string[] = [];

    const w = window as DomcastBridgeWindow;
    w.__domcastEmit = (ev) => emitted.push(ev);
    w.__domcastAsset = (url) => {
      seenAssets.push(url);
      return "dcast://a/0011223344556677";
    };

    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();
    cap.mark("bridge-test");
    cap.stop();

    expect(emitted.some((e) => e[1] === "kf")).toBe(true);
    expect(emitted.some((e) => e[1] === "mark" && e[2].name === "bridge-test")).toBe(true);
    expect(seenAssets).toContain("https://example.com/pic.png");
    expect(JSON.stringify(emitted)).toContain("dcast://a/0011223344556677");
  });

  it("records console and fetch events in trace mode", async () => {
    document.body.innerHTML = `<div>trace</div>`;
    const origFetch = window.fetch;
    const origLog = console.log;
    window.fetch = vi.fn(
      async () =>
        new Response("{}", {
          status: 201,
          headers: { "content-length": "2" },
        })
    ) as typeof fetch;

    const cap = createCapture({ trace: true, canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    console.info("hello", { ok: true });
    await window.fetch("https://api.example.com/items", {
      method: "POST",
      headers: { Authorization: "Bearer top-secret", "Content-Type": "application/json" },
      body: '{"a":1}',
    });

    const logEv = cap.getEvents().find((e) => e[1] === "log");
    expect(logEv).toBeDefined();
    expect(logEv![2]).toEqual({ lvl: "info", text: 'hello {"ok":true}' });

    const netEv = cap.getEvents().find((e) => e[1] === "net");
    expect(netEv).toBeDefined();
    expect(netEv![2]).toMatchObject({
      method: "POST",
      url: "https://api.example.com/items",
      status: 201,
      reqBytes: 7,
      resBytes: 2,
    });
    expect(JSON.stringify(netEv)).not.toContain("top-secret");

    cap.stop();
    window.fetch = origFetch;
    expect(console.log).toBe(origLog);
  });

  it("observes dynamically attached open ShadowRoots and mutations inside them", async () => {
    document.body.innerHTML = `<div id="host"></div>`;
    const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
    cap.start();

    const host = document.getElementById("host")!;
    const sr = host.attachShadow({ mode: "open" });
    const badge = document.createElement("span");
    badge.className = "badge";
    badge.textContent = "New";
    sr.appendChild(badge);

    await tickMicrotask();
    cap.flush();

    const mutEvents = cap.getEvents().filter((e) => e[1] === "mut");
    expect(mutEvents.length).toBe(2);
    const srAdd = (mutEvents[0]![2] as MutPayload).add![0]!;
    expect(srAdd.n[1]).toBe("#s");
    expect(srAdd.n[2]).toBe("open");
    const badgeAdd = (mutEvents[1]![2] as MutPayload).add![0]!;
    expect(badgeAdd.p).toBe(srAdd.n[0]);
    expect(JSON.stringify(badgeAdd.n)).toContain("badge");

    cap.stop();
  });

  it("records CSSStyleSheet.replaceSync and replace events", async () => {
    document.head.innerHTML = `<style id="s">.a { color: red; }</style>`;
    const sheet = (document.getElementById("s") as HTMLStyleElement).sheet!;

    // Polyfill replace/replaceSync on prototype for jsdom if missing
    const proto = CSSStyleSheet.prototype as unknown as {
      replaceSync?: (t: string) => void;
      replace?: (t: string) => Promise<CSSStyleSheet>;
    };
    const hadReplaceSync = typeof proto.replaceSync === "function";
    const hadReplace = typeof proto.replace === "function";
    if (!hadReplaceSync) proto.replaceSync = function () {};
    if (!hadReplace) {
      proto.replace = async function (this: CSSStyleSheet) {
        return this;
      };
    }

    try {
      const cap = createCapture({ canvasFps: 0, keyframeIntervalMs: 0 });
      cap.start();

      sheet.replaceSync(".a:hover { color: blue; }");
      await sheet.replace(".b:focus { color: green; }");

      const cssEvents = cap.getEvents().filter((e) => e[1] === "css");
      expect(cssEvents.length).toBe(2);
      expect(cssEvents[0]![2]).toMatchObject({ op: "replace" });
      expect((cssEvents[0]![2] as { css?: string }).css).toContain(".a.dc-hover");
      expect((cssEvents[1]![2] as { css?: string }).css).toContain(".b.dc-focus");

      cap.stop();
    } finally {
      if (!hadReplaceSync) delete proto.replaceSync;
      if (!hadReplace) delete proto.replace;
    }
  });
});
