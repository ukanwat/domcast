import { afterEach, describe, expect, it } from "vitest";
import { createPlayer } from "../src/player";
import {
  CSP_POLICY,
  SANDBOX_ATTR,
  isForbiddenAttr,
  isForbiddenMeta,
  isForbiddenTag,
  isForbiddenUri,
  sanitizeAttrValue,
  sanitizeCss,
} from "../src/sanitize";
import type { DcastDocument } from "../src/types";
import { makeDoc, makeFrame } from "./helpers";
import { mapStatePseudos } from "../src/sanitize";

describe("Zero-trust sanitizer & XSS torture suite", () => {
  let mount: HTMLDivElement | null = null;

  afterEach(() => {
    mount?.remove();
    mount = null;
  });

  it("blocks all forbidden tags, meta http-equiv, attrs, and URI schemes", () => {
    for (const tag of ["script", "SCRIPT", "noscript", "object", "embed", "applet", "base", "frame", "frameset"]) {
      expect(isForbiddenTag(tag)).toBe(true);
    }
    expect(isForbiddenTag("div")).toBe(false);
    expect(isForbiddenMeta({ "http-equiv": "refresh", content: "0;url=https://evil.test" })).toBe(true);
    expect(isForbiddenMeta({ "HTTP-EQUIV": "Content-Security-Policy", content: "default-src *" })).toBe(true);
    expect(isForbiddenMeta({ name: "viewport", content: "width=device-width" })).toBe(false);

    expect(isForbiddenAttr("onclick")).toBe(true);
    expect(isForbiddenAttr("ONERROR")).toBe(true);
    expect(isForbiddenAttr("autofocus")).toBe(true);
    expect(isForbiddenAttr("srcdoc")).toBe(true);
    expect(isForbiddenAttr("class")).toBe(false);

    expect(isForbiddenUri("javascript:alert(1)")).toBe(true);
    expect(isForbiddenUri("  JaVa\tScRiPt:alert(1)")).toBe(true);
    expect(isForbiddenUri("vbscript:msgbox(1)")).toBe(true);
    expect(isForbiddenUri("data:text/html,<script>alert(1)</script>")).toBe(true);
    expect(isForbiddenUri("data:image/png;base64,iVBORw0KGgo=")).toBe(false);
    expect(isForbiddenUri("dcast://a/abcdef1234567890")).toBe(false);
  });

  it("sanitizes CSS url(), CSS hex escapes, @import, and legacy sinks", () => {
    const resolve = (u: string) =>
      u === "dcast://a/a1" ? "blob:asset-1" : u;

    const evilCss = `
      .a { background: url("javascript:alert(1)"); }
      .b { background: url('\\6a avascript:alert(2)'); }
      .c { background: url(vbscript:msgbox(3)); }
      .d { background: url("data:text/html,<svg onload=alert(4)>"); }
      .e { background: url("dcast://a/a1"); }
      .f { width: expression(alert(5)); -moz-binding: url("x"); behavior: url("y"); }
      @import "javascript:alert(6)";
      </style><script>alert(7)</script>
    `;

    const clean = sanitizeCss(evilCss, resolve);
    expect(clean.toLowerCase()).not.toContain("javascript:");
    expect(clean.toLowerCase()).not.toContain("vbscript:");
    expect(clean.toLowerCase()).not.toContain("data:text/html");
    expect(clean.toLowerCase()).not.toContain("expression(");
    expect(clean.toLowerCase()).not.toContain("</style");
    expect(clean).toContain('url("blob:asset-1")');
  });

  it("sanitizes srcset preserving commas in data: URIs while dropping evil entries", () => {
    const resolve = (u: string) => (u === "dcast://a/img2x" ? "blob:img2x" : u);
    const srcset = sanitizeAttrValue(
      "img",
      "srcset",
      "javascript:alert(1) 1x, data:image/png;base64,abcd 1x, dcast://a/img2x 2x",
      resolve,
    );
    expect(srcset).not.toContain("javascript:");
    expect(srcset).toContain("data:image/png;base64,abcd 1x");
    expect(srcset).toContain("blob:img2x 2x");
  });

  it("strips EVERY XSS vector during keyframe & mutation replay and locks iframe sandbox + CSP", async () => {
    const poisonedDoc: DcastDocument = makeDoc({
      events: [
        [
          0,
          "kf",
          {
            epoch: 0,
            frame: makeFrame({
              sheets: [
                {
                  id: 1,
                  css: `.x { background: url("javascript:alert(1)"); } .ok { color: green; }`,
                },
              ],
              tree: [
                0,
                "#doc",
                {},
                [
                  [1, "#d", "html"],
                  [
                    2,
                    "html",
                    {},
                    [
                      [
                        3,
                        "head",
                        {},
                        [
                          [10, "meta", { "http-equiv": "refresh", content: "0;url=javascript:alert(1)" }],
                          [11, "meta", { "http-equiv": "Content-Security-Policy", content: "default-src *" }],
                          [12, "script", {}, [[13, "#t", "window.__pwned = true;"]]],
                          [14, "base", { href: "https://evil.test/" }],
                          [15, "link", { rel: "stylesheet", href: "https://evil.test/track.css" }],
                        ],
                      ],
                      [
                        4,
                        "body",
                        { onload: "window.__pwned = true" },
                        [
                          [20, "script", {}, [[21, "#t", "alert('xss')"]]],
                          [22, "noscript", {}, [[23, "img", { src: "x", onerror: "alert(1)" }]]],
                          [24, "object", { data: "javascript:alert(1)" }],
                          [25, "embed", { src: "javascript:alert(1)" }],
                          [26, "applet", { code: "Evil" }],
                          [27, "img", { id: "pic", src: "x", onerror: "alert(1)", onclick: "alert(2)" }],
                          [28, "a", { id: "link", href: "  JaVaScRiPt:alert(3)" }, [[29, "#t", "click"]]],
                          [
                            30,
                            "iframe",
                            {
                              id: "sub",
                              srcdoc: "<script>alert(4)</script>",
                              src: "https://evil.test/",
                              sandbox: "allow-scripts allow-same-origin allow-top-navigation",
                            },
                          ],
                          [
                            31,
                            "svg",
                            {},
                            [
                              [32, "image", { "xlink:href": "vbscript:alert(5)" }],
                              [33, "rect", { onmouseover: "alert(6)", width: "10", height: "10" }],
                            ],
                            "svg",
                          ],
                          [
                            34,
                            "div",
                            {
                              id: "styled",
                              style: 'background: url("data:text/html,<script>alert(7)</script>")',
                            },
                            [[35, "#t", "safe content"]],
                          ],
                        ],
                      ],
                    ],
                  ],
                ],
              ],
            }),
          },
        ],
        [
          100,
          "mut",
          {
            epoch: 0,
            add: [
              { p: 4, n: [40, "script", {}, [[41, "#t", "alert('mut')"]]] },
              { p: 4, n: [42, "div", { id: "mut-div", onclick: "alert(8)" }, [[43, "#t", "hi"]]] },
            ],
            attr: [
              [27, "onerror", "alert(9)"],
              [28, "href", "javascript:alert(10)"],
              [30, "srcdoc", "<script>alert(11)</script>"],
            ],
          },
        ],
      ],
    });

    mount = document.createElement("div");
    document.body.appendChild(mount);
    const player = await createPlayer(mount, { src: poisonedDoc });
    await player.seek(200);

    const iframe = mount.querySelector("iframe")!;
    expect(iframe.getAttribute("sandbox")).toBe(SANDBOX_ATTR);
    expect(iframe.getAttribute("sandbox")).not.toContain("allow-scripts");
    expect(iframe.getAttribute("sandbox")).not.toContain("allow-forms");
    expect(iframe.getAttribute("sandbox")).not.toContain("allow-popups");
    expect(iframe.getAttribute("sandbox")).not.toContain("allow-top-navigation");

    const doc = iframe.contentDocument!;
    // Hard CSP meta must be first element in <head>
    const firstHeadEl = doc.head.firstElementChild;
    expect(firstHeadEl?.tagName.toLowerCase()).toBe("meta");
    expect(firstHeadEl?.getAttribute("http-equiv")).toBe("Content-Security-Policy");
    expect(firstHeadEl?.getAttribute("content")).toBe(CSP_POLICY);

    // Zero forbidden tags survive anywhere
    for (const tag of ["script", "noscript", "object", "embed", "applet", "base", "frame", "frameset"]) {
      expect(doc.querySelectorAll(tag).length).toBe(0);
    }

    // Zero forbidden meta tags survive
    const metas = [...doc.querySelectorAll("meta[http-equiv]")];
    expect(metas.length).toBe(1);
    expect(metas[0].getAttribute("content")).toBe(CSP_POLICY);

    // External stylesheet link neutralized (a <link> loads nothing in a replay)
    const linkEl = doc.querySelector("link")!;
    expect([linkEl.getAttribute("href"), linkEl.getAttribute("rel")]).toEqual([null, null]);

    // Zero on* attrs, srcdoc, or dangerous URI schemes survive on ANY element
    for (const el of [...doc.querySelectorAll("*")]) {
      for (const attr of [...el.attributes]) {
        const name = attr.name.toLowerCase();
        const val = attr.value.toLowerCase();
        expect(name.startsWith("on")).toBe(false);
        expect(name).not.toBe("srcdoc");
        expect(val).not.toContain("javascript:");
        expect(val).not.toContain("vbscript:");
        expect(val).not.toContain("data:text/html");
      }
    }

    // Nested iframe forced strictly sandboxed without src/srcdoc
    const subIframe = doc.getElementById("sub")!;
    expect(subIframe.getAttribute("sandbox")).toBe(SANDBOX_ATTR);
    expect(subIframe.getAttribute("src")).toBeNull();
    expect(subIframe.getAttribute("srcdoc")).toBeNull();

    // Safe text survived
    expect(doc.getElementById("styled")?.textContent).toBe("safe content");
    expect(doc.getElementById("mut-div")?.textContent).toBe("hi");

    player.destroy();
  });
});

describe("mapStatePseudos", () => {
  it("rewrites state pseudo-classes in style-rule selectors only", () => {
    expect(mapStatePseudos("a:hover,b:FOCUS-within>i:focus{color:red}")).toBe(
      "a[data-dc-s~=hover],b[data-dc-s~=focus-within]>i[data-dc-s~=focus]{color:red}",
    );
    expect(mapStatePseudos(".x{&:active{color:red}a:hover{b:c}}")).toBe(".x{&[data-dc-s~=active]{color:red}a[data-dc-s~=hover]{b:c}}");
    expect(mapStatePseudos(":not(:defined){}x:defined{}")).toBe(":not(:not([data-dc-undefined])){}x:not([data-dc-undefined]){}");
    expect(mapStatePseudos(":is(a:focus-visible):hover::before{}")).toBe(":is(a[data-dc-s~=focus-visible])[data-dc-s~=hover]::before{}");
  });

  it("leaves at-rules, declarations, strings, comments, escapes and pseudo-element states alone", () => {
    const keep = [
      "@media (hover:hover) and (any-hover:hover){a{color:red}}",
      "@supports selector(:hover){}",
      '[title=":hover"]{}',
      "/* a:hover{} */",
      ".hover\\:bg:focus-x{}",
      "::-webkit-scrollbar-thumb:hover{}",
      "::part(x):hover{}",
      "a{background:url(data:image/svg+xml;utf8,<svg>a:hover{}</svg>)}",
      "a{color:red}",
      "color:red",
    ];
    for (const css of keep) expect(mapStatePseudos(css)).toBe(css);
    expect(mapStatePseudos(".hover\\:u:hover{}")).toBe(".hover\\:u[data-dc-s~=hover]{}");
    expect(mapStatePseudos("::-webkit-scrollbar:hover,a:hover{}")).toBe("::-webkit-scrollbar:hover,a[data-dc-s~=hover]{}");
  });
});

describe("stable scrollbar gutters", () => {
  // A gutter the page asks for keeps its room under hidden scrollbars (renderer `barsCss`).
  it("marks every stable gutter declaration, in rules and inline styles", () => {
    expect(sanitizeCss("#a{scrollbar-gutter:stable both-edges;color:red}")).toBe("#a{scrollbar-gutter:stable both-edges;--dc-sw:auto;color:red}");
    expect(sanitizeCss(":root{scrollbar-gutter: stable !important}")).toBe(":root{scrollbar-gutter: stable !important;--dc-sw:auto}");
    expect(sanitizeCss("scrollbar-gutter:stable")).toBe("scrollbar-gutter:stable;--dc-sw:auto");
    expect(sanitizeCss("#b{scrollbar-gutter:auto}")).toBe("#b{scrollbar-gutter:auto}");
  });
});
