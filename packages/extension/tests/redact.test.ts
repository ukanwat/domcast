// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import type { DcastDocument, FrameSnapshot } from "@domcast/player";
import {
  BLUR_CLASS_NAME,
  BLUR_STYLE_ID,
  applyRedactionRules,
  autoRedactPii,
  buildStableSelector,
  scanPii,
} from "../src/redact";

function makeDoc(): DcastDocument {
  const frame: FrameSnapshot = {
    url: "https://app.example.com/settings",
    title: "Settings",
    vp: { w: 1280, h: 720, dpr: 1 },
    colorScheme: "dark",
    scroll: [0, 0],
    sheets: [{ id: 1, css: "body { color: white; }" }],
    tree: [
      0,
      "#doc",
      {},
      [
        [
          1,
          "html",
          {},
          [
            [
              2,
              "body",
              {},
              [
                [
                  10,
                  "div",
                  { id: "secret-card", class: "card" },
                  [
                    [11, "span", { class: "email" }, [[12, "#t", "alice@example.com"]]],
                    [13, "input", { type: "text", value: "sk-proj1234567890abcdef1234" }],
                  ],
                ],
                [
                  20,
                  "div",
                  { class: "public-info" },
                  [[21, "#t", "Public Heading"]],
                ],
                [
                  30,
                  "div",
                  { class: "avatar-box" },
                  [[31, "#t", "Avatar"]],
                ],
              ],
            ],
          ],
        ],
      ],
    ],
    inputs: [{ id: 13, val: "sk-proj1234567890abcdef1234" }],
  };

  return {
    v: 1,
    meta: {
      createdAt: "2026-12-21T00:00:00.000Z",
      generator: "test",
      title: "Redact Test",
      url: "https://app.example.com/settings",
      viewport: { w: 1280, h: 720, dpr: 1 },
      colorScheme: "dark",
      durationMs: 6000,
      pages: [{ t: 0, url: "https://app.example.com/settings", title: "Settings", epoch: 0 }],
    },
    assets: {},
    events: [
      [0, "kf", { epoch: 0, frame }],
      [
        1000,
        "mut",
        {
          epoch: 0,
          txt: [
            [12, "alice.updated@example.com"],
            [21, "Still Public"],
          ],
          attr: [[13, "value", "ghp_1234567890abcdefghij1234"]],
          add: [
            {
              p: 10,
              n: [14, "span", {}, [[15, "#t", "Added child secret"]]],
            },
          ],
        },
      ],
      [1500, "inp", { epoch: 0, id: 13, val: "typed-secret" }],
      [2000, "ptr", { epoch: 0, k: "c", x: 50, y: 50, id: 10, label: "alice@example.com" }],
      // Periodic second keyframe
      [5000, "kf", { epoch: 0, frame: JSON.parse(JSON.stringify(frame)) as FrameSnapshot }],
    ],
  };
}

describe("redact (retroactive DOM redaction & PII scanner)", () => {
  it("retroactively redacts text, attrs, added children, inputs, and subsequent keyframes", () => {
    const original = makeDoc();
    const { doc, report } = applyRedactionRules(original, [
      { id: "r1", action: "redact", selector: "#secret-card" },
    ]);

    expect(report.nodesMatched).toBeGreaterThanOrEqual(2);
    const json = JSON.stringify(doc);

    // Every occurrence inside #secret-card across t=0 kf, t=1000 mut, t=1500 inp, t=2000 ptr, t=5000 kf is wiped
    expect(json).not.toContain("alice@example.com");
    expect(json).not.toContain("alice.updated@example.com");
    expect(json).not.toContain("sk-proj1234567890abcdef1234");
    expect(json).not.toContain("ghp_1234567890abcdefghij1234");
    expect(json).not.toContain("Added child secret");
    expect(json).not.toContain("typed-secret");
    expect(json).toContain("[REDACTED]");

    // Unrelated public content remains untouched
    expect(json).toContain("Public Heading");
    expect(json).toContain("Still Public");

    // Input document was NOT mutated
    expect(JSON.stringify(original)).toContain("alice@example.com");
  });

  it("retroactively blurs elements across all keyframes and injects blur stylesheet", () => {
    const { doc } = applyRedactionRules(makeDoc(), [
      { id: "b1", action: "blur", selector: ".avatar-box" },
    ]);

    const kfs = doc.events.filter((e) => e[1] === "kf");
    expect(kfs).toHaveLength(2);
    for (const kf of kfs) {
      const frame = kf[2].frame;
      expect(frame.sheets.some((s) => s.id === BLUR_STYLE_ID && s.css.includes(BLUR_CLASS_NAME))).toBe(true);
      expect(JSON.stringify(frame.tree)).toContain(`"avatar-box ${BLUR_CLASS_NAME}"`);
    }
  });

  it("retroactively removes elements and drops mutations targeting removed subtrees", () => {
    const { doc } = applyRedactionRules(makeDoc(), [
      { id: "x1", action: "remove", selector: "#secret-card" },
    ]);

    const json = JSON.stringify(doc);
    expect(json).not.toContain("secret-card");
    expect(json).not.toContain("alice@example.com");
    expect(json).not.toContain("alice.updated@example.com");
    expect(json).not.toContain("Added child secret");
    expect(json).not.toContain("typed-secret");

    // Public mutations survive
    expect(json).toContain("Still Public");
  });

  it("detects and auto-redacts emails, JWTs, API keys, and Luhn-valid credit cards (no false positives)", () => {
    const jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    const apiKey = "sk-ant-api03-1234567890abcdef";
    const validCard = "4111 1111 1111 1111"; // Luhn valid
    const invalidCard = "1234 5678 9012 3456"; // NOT Luhn valid

    const doc = makeDoc();
    doc.events.push(
      [3000, "log", { lvl: "warn", text: `Token=${jwt} Card=${validCard} NotCard=${invalidCard}` }],
      [
        3500,
        "net",
        {
          method: "POST",
          url: "https://api.example.com/auth",
          status: 200,
          durMs: 40,
          reqBody: JSON.stringify({ key: apiKey, email: "bob@company.io" }),
          resBody: `{"ok":true}`,
        },
      ],
    );

    const findings = scanPii(doc);
    const kinds = new Set(findings.map((f) => f.kind));
    expect(kinds.has("email")).toBe(true);
    expect(kinds.has("jwt")).toBe(true);
    expect(kinds.has("api_key")).toBe(true);
    expect(kinds.has("credit_card")).toBe(true);
    // Only the Luhn-valid card should be flagged
    expect(findings.filter((f) => f.kind === "credit_card")).toHaveLength(1);

    const result = autoRedactPii(doc);
    expect(result.replacements).toBeGreaterThanOrEqual(7);
    const outJson = JSON.stringify(result.doc);
    expect(outJson).not.toContain("alice@example.com");
    expect(outJson).not.toContain("bob@company.io");
    expect(outJson).not.toContain(jwt);
    expect(outJson).not.toContain(apiKey);
    expect(outJson).not.toContain(validCard);
    expect(outJson).not.toContain("ghp_1234567890abcdefghij1234");
    // Non-Luhn number must stay untouched
    expect(outJson).toContain(invalidCard);
  });

  it("builds stable selectors for clicked elements inside DOM", () => {
    document.body.innerHTML = `<div id="card"><span data-testid="user-email">a@b.com</span><p>One</p><p>Two</p></div>`;
    expect(buildStableSelector(document.getElementById("card")!)).toBe("#card");
    expect(buildStableSelector(document.querySelector('[data-testid="user-email"]')!)).toBe(
      '[data-testid="user-email"]',
    );
    expect(buildStableSelector(document.querySelectorAll("p")[1])).toBe("#card > p:nth-of-type(2)");
  });
});
