# Agent Debugging & UI Proof Recording

Two core agent workflows:
1. **Human → Agent:** Read a user-supplied bug `.dcast` in ~400–1500 tokens, pinpoint the exact DOM/CSS/network regression, and emit a runnable Playwright reproduction test.
2. **Agent → Human:** Record a clean, tamper-free, self-contained `.dcast` proving a UI fix works while driving Playwright or BrowserOS.

## 1. Human → Agent: 3-Level UI Bug Triage

Never dump raw HTML by default. Always drill down progressively:

### Level 1 — Executive Timeline (~400 tokens)
```bash
domcast inspect bug.dcast --json --fields meta,clicks,errors
```
Find timestamps of:
- Failed clicks or unexpected navigations
- Console errors (`log` events)
- Failed HTTP calls (`net` events)
- Named markers (`mark` events)

### Level 2 — Semantic DOM Snapshot (~600–1500 tokens)
Jump to the exact timestamp with bounding boxes:
```bash
domcast inspect bug.dcast --at 4.2s --boxes
```
Example output:
```text
@4.20s https://app.local/settings (1280x800)
- dialog "Create API Key" [node=n184 box=390,210,500,320]
  - textbox "Key name" value="prod-sync" [node=n190 box=414,290,452,38]
  - button "Generate" [node=n195 box=740,468,126,38]
  - alert "500 Internal Server Error" [node=n201 box=414,344,452,32]
```
Narrow further when truncated (check `stderr` for truncation notices):
```bash
# Scope by selector or nodeId, adjust depth/budget, inspect computed styles
domcast inspect bug.dcast --at 4.2s --selector "#modal" --depth 6 --max-chars 8000 --styles
domcast inspect bug.dcast --at 4.2s --around n201 --boxes
# Last resort only after narrowing:
domcast inspect bug.dcast --at 4.2s --around n201 --raw-html
```

### Level 3 — Exact Semantic Diff
Compare DOM, style, and network changes across the failing interaction:
```bash
domcast inspect bug.dcast --diff 3.9s..4.3s --json
```

### Compare Two Recordings (works / broken, before / after a fix)
`domcast diff` aligns the two DOM trees by identity (`id`, test id, role + accessible name), not by
node id, so it compares recordings from different sessions, builds or browsers:
```bash
domcast diff works.dcast broken.dcast --json                 # final states
domcast diff before.dcast after.dcast --at-a 4.2s --at-b 3.9s --json
```
Read `identical` first, then `summary`, then `changes[]` (`op`: added | removed | changed | text,
with `path`, `role`, `name`, `attrs`, `input`, `text`), `assets` (changed bytes behind the same URL)
and `styles`. `--max-changes` caps the list (stderr notes truncation; counts stay complete).

### Timeline Search & Asset Audit
```bash
# Find the exact ms an error string first appeared across the whole timeline
domcast inspect bug.dcast --search "Internal Server Error" --json

# Check if a broken/missing asset or oversized bundle caused slow load
domcast inspect bug.dcast --assets --json
```

### Generate a Runnable Playwright Repro Test
```bash
domcast inspect bug.dcast --to-playwright -o repro.spec.ts
```
Run `repro.spec.ts` to reproduce the bug deterministically, fix the code, and re-run to confirm green.

## 2. Agent → Human: Verifiable UI Proof Recording

When you finish implementing or fixing a UI feature, record proof using non-blocking session commands so you never juggle background processes or `SIGINT`:

```bash
# 1. Start recording attached to BrowserOS / Chrome / Playwright CDP
domcast start proof-raw.dcast --cdp 9222 --trace --json
# -> { "session": "s1", "pid": 48210, "out": "proof-raw.dcast" }

# 2. Drive the browser normally and drop semantic markers at key states
domcast mark "before-submit" --label "Form filled" --selector "#create-form"
# ... click submit, wait for UI update, assert success ...
domcast mark "after-submit" --label "Toast confirms creation" --selector "[role='status']"

# 3. Stop cleanly and read compact stats
domcast stop --session s1 --json
# -> { "file": "proof-raw.dcast", "bytes": 148220, "duration_ms": 14200, "pages": 3, "clicks": 6 }
```

### Sanitize & Verify Before Handing Back
Even on staging data, run a PII check before publishing or attaching a proof recording:
```bash
domcast patch proof-raw.dcast -o proof.dcast --redact ".api-key,[data-pii]" --verify-no-pii
```
Optionally export an offline `.html` file or Markdown guide for PR comments:
```bash
domcast export proof.dcast -o proof.html --template minimal
domcast export proof.dcast -o proof.md --to guide --crop-pad 48
```

### Wrapping a Playwright Script Instead
If you already have an automated script:
```bash
domcast rec proof-raw.dcast -- node scripts/verify-ui.mjs
```
Or inside Playwright directly with `@domcast/playwright`:
```ts
import { attachDomcast } from "@domcast/playwright";
const cast = await attachDomcast(page, { trace: true });
await page.goto("http://localhost:3000/settings");
await cast.mark("settings-loaded");
await cast.save("proof-raw.dcast");
```

## 3. Recovering from Exit Codes

- `2` (bad args/selector/range): fix syntax and retry.
- `3` (file/node/selector not found): run `domcast inspect <file> --json` or `--at <t> --boxes` to get valid node IDs (`n42`) or selectors.
- `4` (output exists): pass `--force`, write to a new `-o` path, or use `--in-place`.
- `5` (CDP failure/timeout): confirm browser is running with remote debugging (`9222` or `ws://...`) and retry.
- `6` (policy gate failed): `--verify-no-pii` caught residual secrets — expand `--redact`/`--replace` rules and re-run.

When `--json` is set, read `error.next_commands` in the JSON payload for exact follow-up commands.
