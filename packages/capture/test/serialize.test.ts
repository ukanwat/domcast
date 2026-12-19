import { describe, expect, it, vi } from "vitest";
import {
  PASSWORD_MASK,
  NodeRegistry,
  SheetRegistry,
  serializeFrame,
  stripSensitiveHeaders,
} from "../src/index.js";
import type { AssetHint, DomNode } from "../src/index.js";

function findNodes(
  node: DomNode,
  predicate: (n: DomNode) => boolean,
  out: DomNode[] = []
): DomNode[] {
  if (predicate(node)) out.push(node);
  if (node[1] === "#s") {
    for (const child of node[4] ?? []) findNodes(child, predicate, out);
  } else if (node[1] === "#f") {
    findNodes(node[2].tree, predicate, out);
  } else if (node[1] !== "#d" && node[1] !== "#t" && node[1] !== "#c") {
    for (const child of node[3] ?? []) findNodes(child, predicate, out);
  }
  return out;
}

describe("serializeFrame", () => {
  it("encodes exact DomNode tuples for doctype, elements, text, SVG, and MathML", () => {
    document.open();
    document.write(`<!DOCTYPE html>
      <html>
        <head><title>Test Page</title></head>
        <body>
          <main id="app" class="shell">
            <h1>Hello</h1>
            <!-- hidden comment -->
            <svg viewBox="0 0 100 100">
              <defs><linearGradient id="grad"></linearGradient></defs>
              <rect width="50" height="50" fill="url(#grad)"></rect>
              <use href="/sprites/icons.svg#star"></use>
              <use href="#local-icon"></use>
            </svg>
            <math><mrow><mi>x</mi><mo>=</mo><mn>1</mn></mrow></math>
          </main>
        </body>
      </html>`);
    document.close();

    const assets: AssetHint[] = [];
    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry(), {
      baseUrl: "https://example.com/docs/page.html",
      onAsset: (hint) => {
        assets.push(hint);
        if (hint.url === "https://example.com/sprites/icons.svg") {
          return "dcast://a/deadbeef01234567";
        }
      },
    });

    expect(snap.title).toBe("Test Page");
    expect(snap.tree[0]).toBe(0);
    expect(snap.tree[1]).toBe("#doc");

    const doctypes = findNodes(snap.tree, (n) => n[1] === "#d");
    expect(doctypes.length).toBe(1);
    expect(doctypes[0]?.[2]).toBe("html");

    // Comments excluded by default
    expect(findNodes(snap.tree, (n) => n[1] === "#c").length).toBe(0);

    // SVG namespace & camelCase tag preserved
    const svgs = findNodes(snap.tree, (n) => n[1] === "svg");
    expect(svgs.length).toBe(1);
    expect(svgs[0]?.[4]).toBe("svg");

    const grads = findNodes(snap.tree, (n) => n[1] === "linearGradient");
    expect(grads.length).toBe(1);
    expect(grads[0]?.[4]).toBe("svg");

    // External SVG <use href> rewritten with fragment preserved; local #local-icon untouched
    const uses = findNodes(snap.tree, (n) => n[1] === "use");
    expect(uses.length).toBe(2);
    expect((uses[0]?.[2] as Record<string, string>).href).toBe(
      "dcast://a/deadbeef01234567#star"
    );
    expect((uses[1]?.[2] as Record<string, string>).href).toBe("#local-icon");
    expect(assets.some((a) => a.kind === "svg-use" && a.url.endsWith("/sprites/icons.svg"))).toBe(true);

    // MathML namespace preserved
    const maths = findNodes(snap.tree, (n) => n[1] === "math");
    expect(maths.length).toBe(1);
    expect(maths[0]?.[4]).toBe("math");
  });

  it("assigns stable monotonic u32 node IDs across repeated serialization", () => {
    document.body.innerHTML = `<div id="one"><span id="two">Hi</span></div>`;
    const nodeReg = new NodeRegistry();
    const sheetReg = new SheetRegistry();

    const s1 = serializeFrame(document, nodeReg, sheetReg);
    const s2 = serializeFrame(document, nodeReg, sheetReg);

    const div1 = findNodes(s1.tree, (n) => n[1] === "div" && (n[2] as Record<string, string>)?.id === "one")[0]!;
    const div2 = findNodes(s2.tree, (n) => n[1] === "div" && (n[2] as Record<string, string>)?.id === "one")[0]!;
    expect(div1[0]).toBe(div2[0]);
    expect(div1[0]).toBeGreaterThan(0);

    const span1 = findNodes(s1.tree, (n) => n[1] === "span")[0]!;
    expect(span1[0]).toBeGreaterThan(div1[0]);
  });

  it("captures live form state and ALWAYS masks password inputs", () => {
    document.body.innerHTML = `
      <form>
        <input id="email" type="text" value="initial">
        <input id="pw" type="password" value="attr-secret-123">
        <input id="agree" type="checkbox">
        <textarea id="bio">default</textarea>
        <select id="plan">
          <option value="free">Free</option>
          <option value="pro">Pro</option>
        </select>
      </form>`;

    const email = document.getElementById("email") as HTMLInputElement;
    const pw = document.getElementById("pw") as HTMLInputElement;
    const agree = document.getElementById("agree") as HTMLInputElement;
    const bio = document.getElementById("bio") as HTMLTextAreaElement;
    const plan = document.getElementById("plan") as HTMLSelectElement;

    email.value = "alex@acme.dev";
    pw.value = "super-secret-live-password!";
    agree.checked = true;
    bio.value = "Building domcast";
    plan.selectedIndex = 1;

    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry());
    const serialized = JSON.stringify(snap);

    // Raw password MUST NEVER appear anywhere in snapshot
    expect(serialized).not.toContain("super-secret-live-password!");
    expect(serialized).not.toContain("attr-secret-123");

    const inputs = snap.inputs ?? [];
    expect(inputs.some((i) => i.val === "alex@acme.dev")).toBe(true);
    expect(inputs.some((i) => i.val === PASSWORD_MASK)).toBe(true);
    expect(inputs.some((i) => i.chk === true)).toBe(true);
    expect(inputs.some((i) => i.val === "Building domcast")).toBe(true);
    expect(inputs.some((i) => i.sel === 1)).toBe(true);

    const pwNode = findNodes(snap.tree, (n) => n[1] === "input" && (n[2] as Record<string, string>)?.id === "pw")[0]!;
    expect((pwNode[2] as Record<string, string>).value).toBe(PASSWORD_MASK);
  });

  it("captures open Shadow DOM and adoptedStyleSheets on document and shadowRoot", () => {
    document.body.innerHTML = `<div id="host"></div>`;
    const host = document.getElementById("host")!;
    const sr = host.attachShadow({ mode: "open" });
    sr.innerHTML = `<button class="sh-btn">Click me</button>`;

    const docSheet = {
      href: "https://example.com/theme.css",
      media: { mediaText: "" },
      disabled: false,
      ownerNode: null,
      cssRules: [{ cssText: ".doc-btn:hover { color: red; }" }],
    } as unknown as CSSStyleSheet;

    const shadowSheet = {
      href: "https://example.com/components/card.css",
      media: { mediaText: "screen" },
      disabled: false,
      ownerNode: null,
      cssRules: [{ cssText: ".sh-btn:focus { background: url(../img/bg.png); }" }],
    } as unknown as CSSStyleSheet;

    Object.defineProperty(document, "adoptedStyleSheets", {
      configurable: true,
      value: [docSheet],
    });
    Object.defineProperty(sr, "adoptedStyleSheets", {
      configurable: true,
      value: [shadowSheet],
    });

    const seenAssetUrls: string[] = [];
    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry(), {
      baseUrl: "https://example.com/app/",
      onAsset: (h) => {
        seenAssetUrls.push(h.url);
        return "dcast://a/1111222233334444";
      },
    });

    // Clean up test override
    delete (document as unknown as Record<string, unknown>).adoptedStyleSheets;

    expect(snap.adoptedSheets?.length).toBe(1);
    const shadowNodes = findNodes(snap.tree, (n) => n[1] === "#s");
    expect(shadowNodes.length).toBe(1);
    expect(shadowNodes[0]?.[2]).toBe("open");
    const shadowSheetIds = shadowNodes[0]?.[3] as number[];
    expect(shadowSheetIds?.length).toBe(1);

    const docRec = snap.sheets.find((s) => s.id === snap.adoptedSheets![0]);
    expect(docRec?.adopted).toBe(true);
    expect(docRec?.css).toContain(".doc-btn.dc-hover");

    const shRec = snap.sheets.find((s) => s.id === shadowSheetIds[0]);
    expect(shRec?.adopted).toBe(true);
    expect(shRec?.media).toBe("screen");
    expect(shRec?.css).toContain(".sh-btn.dc-focus");
    expect(shRec?.css).toContain("dcast://a/1111222233334444");
    expect(seenAssetUrls).toContain("https://example.com/img/bg.png");
  });

  it("strips forbidden tags, meta refresh/CSP, on* handlers, srcdoc, and forbidden URI schemes", () => {
    document.head.innerHTML = `
      <meta http-equiv="refresh" content="0;url=https://evil.com">
      <meta http-equiv="Content-Security-Policy" content="default-src 'self'">
      <meta name="description" content="safe">
      <base href="https://evil.com/">
      <script>window.__xss = 1;</script>
    `;
    document.body.innerHTML = `
      <div id="wrap" onclick="alert(1)" ONMOUSEOVER="alert(2)">
        <a id="bad1" href="javascript:alert(1)">Bad1</a>
        <a id="bad2" href="  java\tscript:alert(2)">Bad2</a>
        <a id="bad3" href="vbscript:msgbox(1)">Bad3</a>
        <a id="bad4" href="data:text/html,<script>alert(1)</script>">Bad4</a>
        <a id="good" href="https://utkarshkanwat.com">Good Link</a>
        <iframe id="fr" srcdoc="<script>alert(1)</script>" src="https://example.com/empty"></iframe>
        <noscript><img src="track.png"></noscript>
        <object data="evil.swf"></object>
        <embed src="evil.swf">
        <applet code="Evil.class"></applet>
        <form action="javascript:steal()"><button formaction="javascript:steal()">Go</button></form>
        <div id="styled" style="background: url(javascript:alert(1)); color: green">OK</div>
      </div>
    `;

    const fetchedAssets: string[] = [];
    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry(), {
      baseUrl: "https://example.com/",
      onAsset: (h) => {
        fetchedAssets.push(h.url);
      },
    });

    const json = JSON.stringify(snap);
    for (const forbidden of [
      "script",
      "noscript",
      "object",
      "embed",
      "applet",
      "base",
      "onclick",
      "ONMOUSEOVER",
      "srcdoc",
      "evil.com",
      "javascript:",
      "vbscript:",
      "data:text/html",
    ]) {
      // Avoid matching harmless strings like "description" or tag names inside safe text
      if (forbidden === "script") {
        expect(findNodes(snap.tree, (n) => n[1] === "script").length).toBe(0);
      } else {
        expect(json.toLowerCase()).not.toContain(forbidden.toLowerCase());
      }
    }

    // Safe meta and safe hyperlink preserved, hyperlink NOT fetched as asset
    expect(findNodes(snap.tree, (n) => n[1] === "meta").length).toBe(1);
    const goodLink = findNodes(
      snap.tree,
      (n) => n[1] === "a" && (n[2] as Record<string, string>)?.id === "good"
    )[0]!;
    expect((goodLink[2] as Record<string, string>).href).toBe("https://utkarshkanwat.com");
    expect(fetchedAssets).not.toContain("https://utkarshkanwat.com");
  });

  it("captures active img.currentSrc and tracks Top-Layer modals/popovers", () => {
    document.body.innerHTML = `
      <img id="hero" src="/small.png" srcset="/small.png 1x, /large.png 2x">
      <dialog id="dlg">Modal</dialog>
      <div id="pop" popover>Popover</div>
    `;
    const img = document.getElementById("hero") as HTMLImageElement;
    Object.defineProperty(img, "currentSrc", {
      configurable: true,
      value: "https://cdn.example.com/large.png",
    });

    const dlg = document.getElementById("dlg")!;
    const pop = document.getElementById("pop")!;
    const modalDialogs = new WeakSet<Element>([dlg]);
    const openPopovers = new WeakSet<Element>([pop]);

    const onAsset = vi.fn((h: AssetHint) =>
      h.url.includes("large.png") ? "dcast://a/abcdef0123456789" : undefined
    );

    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry(), {
      baseUrl: "https://cdn.example.com/",
      onAsset,
      modalDialogs,
      openPopovers,
    });

    const imgNode = findNodes(snap.tree, (n) => n[1] === "img")[0]!;
    const imgAttrs = imgNode[2] as Record<string, string>;
    expect(imgAttrs.src).toBe("dcast://a/abcdef0123456789");
    expect(imgAttrs.srcset).toBeUndefined();

    expect(snap.topLayer).toEqual([
      { id: findNodes(snap.tree, (n) => n[1] === "dialog")[0]![0], kind: "dialog-modal" },
      { id: findNodes(snap.tree, (n) => n[1] === "div")[0]![0], kind: "popover" },
    ]);
  });

  it("captures same-origin iframe as #f node", () => {
    document.body.innerHTML = `<iframe id="child"></iframe>`;
    const iframe = document.getElementById("child") as HTMLIFrameElement;
    const childDoc = iframe.contentDocument!;
    childDoc.body.innerHTML = `<p>Inside frame</p>`;

    const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry());
    const frames = findNodes(snap.tree, (n) => n[1] === "#f");
    expect(frames.length).toBe(1);
    const innerP = findNodes(frames[0]![2].tree, (n) => n[1] === "p");
    expect(innerP.length).toBe(1);
  });

  it("strips Authorization, Cookie, Set-Cookie, and API key headers", () => {
    const cleaned = stripSensitiveHeaders({
      "Content-Type": "application/json",
      Authorization: "Bearer secret",
      cookie: "sid=abc",
      "Set-Cookie": "sid=xyz",
      "X-Api-Key": "sk-123",
      "X-Trace-Id": "t-42",
    });
    expect(cleaned).toEqual({
      "Content-Type": "application/json",
      "X-Trace-Id": "t-42",
    });
  });

  it("rasterizes loaded blob: images immediately via offscreen canvas and notifies onAsset", () => {
    document.body.innerHTML = `<img id="blob-img" src="blob:https://example.com/1234">`;
    const img = document.getElementById("blob-img") as HTMLImageElement;
    Object.defineProperty(img, "complete", { configurable: true, value: true });
    Object.defineProperty(img, "naturalWidth", { configurable: true, value: 4 });
    Object.defineProperty(img, "naturalHeight", { configurable: true, value: 4 });

    const origCreate = document.createElement.bind(document);
    const drawImage = vi.fn();
    const fakeDataUrl = "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=";
    const spy = vi.spyOn(document, "createElement").mockImplementation((tag: string) => {
      if (tag === "canvas") {
        return {
          width: 0,
          height: 0,
          getContext: () => ({ drawImage }),
          toDataURL: () => fakeDataUrl,
        } as unknown as HTMLCanvasElement;
      }
      return origCreate(tag);
    });

    try {
      const hints: AssetHint[] = [];
      const snap = serializeFrame(document, new NodeRegistry(), new SheetRegistry(), {
        baseUrl: "https://example.com/",
        onAsset: (h) => {
          hints.push(h);
          if (h.kind === "blob-image") return "dcast://a/9988776655443322";
        },
      });

      expect(drawImage).toHaveBeenCalledTimes(1);
      expect(hints.length).toBe(1);
      expect(hints[0]?.kind).toBe("blob-image");
      expect(hints[0]?.dataUrl).toBe(fakeDataUrl);
      expect(hints[0]?.bytes?.byteLength).toBeGreaterThan(0);

      const imgNode = findNodes(snap.tree, (n) => n[1] === "img")[0]!;
      expect((imgNode[2] as Record<string, string>).src).toBe("dcast://a/9988776655443322");
    } finally {
      spy.mockRestore();
    }
  });
});
