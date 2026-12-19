import { describe, expect, it } from "vitest";
import { augmentPseudoSelectors, rewriteCssUrls } from "../src/index.js";

describe("augmentPseudoSelectors", () => {
  it("augments :hover, :focus, :focus-visible, and :active", () => {
    expect(augmentPseudoSelectors(".btn:hover { color: red; }")).toBe(
      ".btn:hover, .btn.dc-hover { color: red; }"
    );
    expect(augmentPseudoSelectors("input:focus { outline: none; }")).toBe(
      "input:focus, input.dc-focus { outline: none; }"
    );
    expect(augmentPseudoSelectors("a:focus-visible { ring: 2px; }")).toBe(
      "a:focus-visible, a.dc-focus { ring: 2px; }"
    );
    expect(augmentPseudoSelectors(".btn:active { scale: 0.98; }")).toBe(
      ".btn:active, .btn.dc-active { scale: 0.98; }"
    );
  });

  it("does not touch :focus-within or partial identifiers", () => {
    const css = ".group:focus-within { border-color: blue; }";
    expect(augmentPseudoSelectors(css)).toBe(css);
  });

  it("handles comma-separated selector lists and combined pseudo-classes", () => {
    expect(
      augmentPseudoSelectors("a:hover, button:focus, .card:hover:active { opacity: 1; }")
    ).toBe(
      "a:hover, a.dc-hover, button:focus, button.dc-focus, .card:hover:active, .card.dc-hover.dc-active { opacity: 1; }"
    );
  });

  it("preserves pseudo-elements (::before, ::after)", () => {
    expect(augmentPseudoSelectors(".btn:hover::before { content: ''; }")).toBe(
      ".btn:hover::before, .btn.dc-hover::before { content: ''; }"
    );
  });

  it("handles functional pseudo-classes :is(), :where(), :has(), and :not()", () => {
    expect(augmentPseudoSelectors(":is(a, button):hover { color: blue; }")).toBe(
      ":is(a, button):hover, :is(a, button).dc-hover { color: blue; }"
    );
    expect(augmentPseudoSelectors(".btn:not(:disabled):hover { cursor: pointer; }")).toBe(
      ".btn:not(:disabled):hover, .btn:not(:disabled).dc-hover { cursor: pointer; }"
    );
    expect(augmentPseudoSelectors(".row:has(> .del:hover) { background: pink; }")).toBe(
      ".row:has(> .del:hover), .row.dc-hover:has(> .del.dc-hover)".includes("dc-hover")
        ? ".row:has(> .del:hover), .row:has(> .del.dc-hover) { background: pink; }"
        : ""
    );
    // :not(:hover) should NOT produce an inverted broken selector
    expect(augmentPseudoSelectors(".item:not(:hover) { opacity: 0.7; }")).toBe(
      ".item:not(:hover) { opacity: 0.7; }"
    );
  });

  it("recurses safely into nested @media, @supports, @layer, and @container rules", () => {
    const css = `
      @media (hover: hover) {
        @layer components {
          .nav > li:hover > .menu { display: block; }
          @supports (display: grid) {
            .tile:focus-visible { outline: 2px solid blue; }
          }
        }
      }
      @keyframes pulse {
        from { opacity: 0; }
        to { opacity: 1; }
      }
      @font-face {
        font-family: "Inter";
        src: url("inter.woff2");
      }
    `;
    const out = augmentPseudoSelectors(css);
    expect(out).toContain(".nav > li:hover > .menu, .nav > li.dc-hover > .menu");
    expect(out).toContain(".tile:focus-visible, .tile.dc-focus");
    expect(out).toContain("@keyframes pulse");
    expect(out).toContain('font-family: "Inter"');
  });

  it("supports CSS nesting", () => {
    const css = `.card { color: black; &:hover { color: blue; } }`;
    expect(augmentPseudoSelectors(css)).toBe(
      `.card { color: black; &:hover, &.dc-hover { color: blue; } }`
    );
  });

  it("ignores :hover inside comments, strings, and attribute selectors", () => {
    const css = `/* .fake:hover {} */ .real[data-state=":hover"]::after { content: ":hover"; }`;
    expect(augmentPseudoSelectors(css)).toBe(css);
  });

  it("is idempotent when re-run", () => {
    const once = augmentPseudoSelectors(".btn:hover, .inp:focus { color: red; }");
    const twice = augmentPseudoSelectors(once);
    expect(twice).toBe(once);
  });
});

describe("rewriteCssUrls", () => {
  it("resolves relative url(...) and @import against stylesheet base URL and invokes onAsset", () => {
    const css = `
      @import "../base/reset.css";
      .hero { background-image: url(../img/hero.png); }
      .icon { mask-image: url('icon.svg'); }
      .grad { fill: url(#my-grad); }
      .data { background: url("data:image/png;base64,AAAA"); }
      .evil { background: url("javascript:alert(1)"); }
      .evil2 { background: url("data:text/html,<script>x</script>"); }
    `;

    const seen: string[] = [];
    const out = rewriteCssUrls(css, "https://cdn.example.com/assets/css/app.css", (hint) => {
      seen.push(hint.url);
      if (hint.url.endsWith("hero.png")) return "dcast://a/aaaabbbbccccdddd";
      return undefined;
    });

    expect(out).toContain('@import "https://cdn.example.com/assets/base/reset.css"');
    expect(out).toContain('url("dcast://a/aaaabbbbccccdddd")');
    expect(out).toContain("url('https://cdn.example.com/assets/css/icon.svg')");
    expect(out).toContain('url("#my-grad")');
    expect(out).toContain('url("data:image/png;base64,AAAA")');
    expect(out).not.toContain("javascript:");
    expect(out).not.toContain("data:text/html");
    expect(seen).toEqual([
      "https://cdn.example.com/assets/base/reset.css",
      "https://cdn.example.com/assets/img/hero.png",
      "https://cdn.example.com/assets/css/icon.svg",
    ]);
  });
});
