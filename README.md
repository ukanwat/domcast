# domcast

An open, self-contained, script-free DOM recording format (`.dcast`), Rust CLI toolchain, and ≤15 KB headless browser player — the `asciinema` and `ffmpeg` of the web.

`domcast` keeps the **primitive** small and strict (capture, optimize, redact, seek, inspect, export) and leaves **presentation** 100% yours (normal HTML/CSS, React, Tailwind, GSAP, Remotion, or headless 60fps MP4 rendering).

---

## Why `.dcast`?

| | `.dcast` | MP4 / Screen Recording | `rrweb` | Demo SaaS (Supademo, Arcade, etc.) |
|---|---|---|---|---|
| **Typical size (15–30s flow)** | ~100–300 KB | 20–50 MB | JSON + broken external URLs | Cloud-hosted video/iframe |
| **Offline & link-rot proof** | Yes — assets, subsetted fonts & CSS packed inside | Yes | No (external CSS/fonts rot) | No |
| **Lossless zoom & crisp text** | Yes — live DOM | No (pixel blur) | Partial | Limited |
| **Selectable / Ctrl+F text** | Yes — entire timeline | No | No | No |
| **File-level PII redaction** | Yes (`patch --verify-no-pii`) | Manual blur/re-encode | No standard tool | Manual dashboard edits |
| **Random backward seeking** | <30 ms (periodic keyframes) | Codec GOP decode | Slow replay from `t=0` | N/A |
| **Custom branding / Remotion** | 100% user-owned via headless API | Re-edit in NLE | No headless render hook | Locked to vendor chrome |
| **AI agent inspection** | ~400–1500 tokens (`inspect`) | Heavy vision frames | Raw multi-MB JSON | Closed SaaS |

---

## Quick Start

### 1. CLI

```bash
# Record a live browser session (multi-page, Ctrl+C stops & optimizes)
domcast rec raw.dcast https://myapp.com --size 1280x800 --redact-preset pii

# Or attach to an existing Chrome / BrowserOS / Playwright CDP endpoint
domcast rec raw.dcast --cdp 9222

# Or wrap any script (sets DOMCAST_CDP_URL, auto-stops on exit)
domcast rec raw.dcast -- node scripts/demo-flow.mjs

# Optimize (SHA-256 dedup, WebP transcode, unused CSS/font pruning, font subsetting)
domcast opt raw.dcast -o opt.dcast --webp-quality 82

# Permanently scrub PII/secrets & verify zero leaks (exits 6 on residual match)
domcast patch opt.dcast -o demo.dcast \
  --replace "real@corp.com=alex@acme.dev" \
  --redact ".api-key,[data-pii]" \
  --verify-no-pii

# Tighten pacing without re-encoding pixels
domcast edit demo.dcast -o tight.dcast --trim 0.8s..16.0s --compress-idle 1.5s

# Preview live with auto-reload while customizing a wrapper
domcast play tight.dcast --wrapper ./examples/minimal-player/index.html --port 4173

# Export (auto-inferred by extension or --to html|mp4|webm|gif|guide)
domcast export tight.dcast -o demo.html --template minimal
domcast export tight.dcast -o launch.mp4 --fps 60 --scale 2 --wrapper ./scene.html
domcast export tight.dcast -o guide.md --crop-pad 48
```

Non-blocking session commands for AI agents driving Playwright or BrowserOS:

```bash
domcast start proof.dcast --cdp 9222 --trace --json
domcast mark "create-project" --label "Create a new workspace" --selector "#new-btn"
domcast stop --session s1 --json
```

3-level token-safe inspection:

```bash
domcast inspect bug.dcast --json --fields meta,clicks,errors   # Level 1 (~400 tokens)
domcast inspect bug.dcast --at 4.2s --boxes                    # Level 2 (~600–1500 tokens)
domcast inspect bug.dcast --diff 3.9s..4.3s --json             # Level 3 exact delta
domcast inspect bug.dcast --search "Internal Server Error" --json
domcast inspect bug.dcast --assets --json
domcast inspect bug.dcast --to-playwright -o repro.spec.ts
```

Every CLI command separates data (`stdout`, valid JSON with `--json` or `DOMCAST_FORMAT=json`) from progress/warnings (`stderr`) and uses deterministic exit codes: `0` success, `2` bad args, `3` missing file/node/selector, `4` output exists without `--force`, `5` browser/CDP error, `6` policy gate failed (`--verify-no-pii`).

### 2. One-Line Web Component (`<domcast-player>`)

```html
<script type="module" src="https://utkarshkanwat.com/domcast/player.js"></script>
<domcast-player src="demo.dcast" controls copy-mode search></domcast-player>
```

### 3. Headless Player API (`@domcast/player`)

≤15 KB gzipped, zero dependencies:

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(mountEl, {
  src: "/demo.dcast",
  fit: "contain",
  copyMode: true,
  syncAnimations: true,
});

await player.seek(4200);
await player.playUntil(8500);
player.setRate(1.5);

const btn = player.rect("#create-btn"); // { x, y, w, h, visible, screen: { x, y, w, h } } | null
const cur = player.cursor();            // { x, y, screen: { x, y }, down, clicking, targetId, selector }

const disposeCss = player.injectCSS(`.card[data-active] { transition: transform 300ms ease; transform: scale(1.04); }`);
const disposeHook = player.onFrame((ms, ctx) => { /* ctx: { ms, doc, byId, query, rect, cursor } */ });

const hits = player.search("webhook");  // [{ ms, nodeId, snippet, rect }]
player.on("click", (e) => { /* ms, nodeId, selector, label, rect */ });
const meta = player.meta();             // { durationMs, viewport, pages, clicks, markers, hasAudio }
```

### 4. Ecosystem Adapters

- **Remotion (`@domcast/remotion`):** `<Domcast src={staticFile("app.dcast")} injectCSS={...} onFrame={(ms, ctx) => ...} />` — binds `useCurrentFrame()` + `delayRender()`/`continueRender()` + `doc.fonts.ready` → `player.seek(ms)`.
- **Playwright (`@domcast/playwright`):** `attachDomcast(page, { trace: true })` → `cast.mark(...)` → `cast.save("checkout.dcast")`.
- **React (`@domcast/react`):** `useDomcast(src)` hook returning `{ ref, ms, playing, meta, cursor, activeMarker, play, pause, seek, playUntil, rect }`.
- **Toolchain in JS (`@domcast/core`):** the CLI's Rust code compiled to WebAssembly. `inspect`, `search`, `diff`, `patch`, `redactPii`, `trim`/`cut`/`speed`, `concat`, `verify` and lazily loaded `opt` give the same output as `domcast … --json` in Node and browsers.
- **Deterministic MP4 hook:** expose `window.__domcastRender = async (ms) => { await player.seek(ms); ... }` in any HTML wrapper and run `domcast export demo.dcast -o out.mp4 --wrapper ./scene.html --fps 60`.

### 5. Agent Skill (`skills/domcast/`)

Install the broad, modular skill (CLI cheatsheet, exit codes, token-budget safety rules, and 4 focused reference guides):

```bash
domcast skill install --target all   # claude | codex | cursor | all
# or
npx skills add ukanwat/domcast
```

---

## Architecture Overview

1. **`.dcast` v1 binary container:** 16-byte little-endian header (`DCAST\x01\x00\x00`, `meta_len`, `flags`), gzipped UTF-8 JSON timeline (`v`, `meta`, `assets`, `audio`, `events`), and raw concatenated binary asset pack (WebP, WOFF2, Opus, SVG/PNG). Browsers inflate natively via `DecompressionStream("gzip")` with zero JS decompression deps and create instant `blob:` URLs with zero base64 overhead.
2. **Engine-first capture:** Attaches over raw CDP WebSockets to capture actual loaded bytes, live `CSSStyleSheet` / `adoptedStyleSheets` rules, pierced open/closed Shadow DOM, and seamless multi-page navigations.
3. **13 orthogonal event types:** `kf`, `mut`, `css`, `inp`, `scr`, `ptr`, `sel`, `vp`, `can`, `nav`, `log`, `net`, `mark`. Periodic `kf` keyframes enable <30 ms random backward seeks.
4. **Rust toolchain:** Single native binary covering `rec`, `start`/`mark`/`stop`, `opt`, `patch`, `edit`, `concat`, `inspect`, `export`, `play`, and `skill`.

---

## Security Model (Zero-Trust Replay)

1. **Double sanitization:** Both Rust (`domcast-format`) and `@domcast/player` strip `<script>`, `<noscript>`, `<object>`, `<embed>`, `<applet>`, `<base>`, `<frame>`, `<frameset>`, `<meta http-equiv="refresh|content-security-policy">`, all `on*` attributes, `srcdoc`, and `javascript:` / `vbscript:` / `data:text/html` URIs.
2. **Hard iframe sandbox:** Replay mounts inside `<iframe sandbox="allow-same-origin">` — never `allow-scripts`, `allow-forms`, `allow-popups`, or `allow-top-navigation`.
3. **Strict CSP:** `default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;` — zero script execution and zero outbound network requests.
4. **Capture-time & publish-time hygiene:** `<input type="password">` is masked to `••••`; `Authorization`/`Cookie`/`Set-Cookie` headers are stripped from optional `--trace` network logs by default; `domcast patch --verify-no-pii` exits `6` if residual secrets remain.

---

## Forkable Examples

| Example | Description |
|---|---|
| [examples/minimal-player/](examples/minimal-player/) | ~80-line `asciinema`-style skin (play/pause, scrub, speed, copy toggle, `Ctrl+F` timeline search) |
| [examples/guided-tour/](examples/guided-tour/) | ~120-line Supademo-style click-through tour (`rect().screen` + `playUntil()` + pulsing beacon + zoom) |
| [examples/scroll-hero/](examples/scroll-hero/) | ~70-line Stripe/Linear-style scroll-driven hero (`scrollProgress → seek(ms)` + dynamic callouts) |
| [examples/remotion-demo/](examples/remotion-demo/) | Remotion composition using `<Domcast>` + spring zoom on `ctx.rect()` + `injectCSS` highlight + title card |

---

## Documentation

- [DESIGN.md](DESIGN.md) — System design, philosophy, container rationale, and pre-mortem
- [CLI-AND-API.md](CLI-AND-API.md) — Authoritative CLI contract, exit codes, and TypeScript API spec
- [SCHEMA.md](SCHEMA.md) — Single-source-of-truth `.dcast` v1 wire format and sanitizer contract
- [skills/domcast/SKILL.md](skills/domcast/SKILL.md) — Modular agent skill and workflow references

## License

MIT — see [LICENSE](LICENSE).
