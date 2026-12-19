import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "../src/element";
import type { DomcastPlayerElement } from "../src/element";
import { encodeDcast, installBlobUrlMocks, makeDoc, makeFrame } from "./helpers";

describe("<domcast-player> web component", () => {
  let blobMock: ReturnType<typeof installBlobUrlMocks>;

  beforeEach(() => {
    blobMock = installBlobUrlMocks();
  });

  afterEach(() => {
    document.body.innerHTML = "";
    blobMock.restore();
    vi.restoreAllMocks();
  });

  it("mounts, loads .dcast binary via fetch, wires controls/copy/search, and destroys on disconnect", async () => {
    const doc = makeDoc({
      events: [
        [0, "kf", { epoch: 0, frame: makeFrame() }],
        [1200, "mut", { epoch: 0, txt: [[7, "Quantum billing enabled"]] }],
      ],
    });
    const binary = encodeDcast(doc);

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response(binary as BodyInit, { status: 200 })),
    );

    const el = document.createElement("domcast-player") as DomcastPlayerElement;
    el.setAttribute("controls", "");
    el.setAttribute("copy-mode", "");
    el.setAttribute("search", "");
    el.setAttribute("src", "https://example.test/demo.dcast");

    const loaded = new Promise<void>((resolve) => {
      el.addEventListener("load", () => resolve(), { once: true });
    });

    document.body.appendChild(el);
    await loaded;

    expect(el.player).not.toBeNull();
    const sr = el.shadowRoot!;
    expect((sr.querySelector(".bar") as HTMLElement).hidden).toBe(false);

    const iframe = sr.querySelector("iframe")!;
    expect(iframe.getAttribute("sandbox")).toBe("allow-same-origin");

    // Copy-mode toggle updates aria-pressed & iframe pointer-events
    const copyBtn = sr.querySelector('button[aria-label="Toggle text copy mode"]') as HTMLButtonElement;
    expect(copyBtn.getAttribute("aria-pressed")).toBe("true");
    copyBtn.click();
    expect(copyBtn.getAttribute("aria-pressed")).toBe("false");
    expect(iframe.style.pointerEvents).toBe("none");

    // Search opens and jumps straight to matching timestamp (1200ms)
    const jumpedTo: number[] = [];
    el.player!.on("time", ({ ms }) => jumpedTo.push(ms));
    const searchBtn = sr.querySelector('button[aria-label="Search timeline"]') as HTMLButtonElement;
    searchBtn.click();
    const sbar = sr.querySelector(".sbar") as HTMLElement;
    expect(sbar.hidden).toBe(false);
    const sinput = sr.querySelector(".sinput") as HTMLInputElement;
    sinput.value = "quantum";
    sinput.dispatchEvent(new Event("input"));

    // Allow microtask seek
    await Promise.resolve();
    expect(sr.querySelector(".scount")?.textContent).toBe("1/1");
    expect(jumpedTo).toContain(1200);
    expect((sr.querySelector(".scrub") as HTMLInputElement).value).toBe("1200");
    expect(sr.querySelector(".time")?.textContent).toBe("0:01 / 0:05");
    // In real browsers iframe.contentDocument is populated inside ShadowRoot;
    // jsdom leaves shadow-hosted iframes without a browsing context.
    if (iframe.contentDocument) {
      expect(iframe.contentDocument.getElementById("title")?.textContent).toBe(
        "Quantum billing enabled",
      );
    }

    // Speed cycles cleanly
    const speedBtn = sr.querySelector('button[aria-label="Playback speed"]') as HTMLButtonElement;
    expect(speedBtn.textContent).toBe("1×");
    speedBtn.click();
    expect(speedBtn.textContent).toBe("1.25×");

    // Unmount cleanly destroys player
    el.remove();
    expect(el.player).toBeNull();
  });
});
