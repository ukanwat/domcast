# Interactive Demos & Guided Walkthroughs

Record multi-page product flows, permanently sanitize sensitive data, tighten pacing, and build 100% custom Supademo-style walkthroughs with zero SaaS lock-in.

## 1. Record a Multi-Page Flow

Choose the capture method that matches your setup:

### Option A: Non-blocking session (BrowserOS / Playwright / existing CDP)
```bash
domcast start raw.dcast --cdp 9222 --json
# Drive navigation, clicks, and form inputs across multiple pages
domcast mark "open-billing" --label "Open Billing Settings" --selector "a[href='/billing']"
domcast mark "upgrade-plan" --label "Switch to Pro" --selector "#upgrade-pro"
domcast stop --json
```

### Option B: Wrap a Playwright / Node script
`domcast rec` sets `DOMCAST_CDP_URL` for the child process and stops automatically on exit:
```bash
domcast rec raw.dcast -- node scripts/demo-flow.mjs
```

### Option C: `@domcast/playwright` adapter inside an existing test or script
```ts
import { attachDomcast } from "@domcast/playwright";

const cast = await attachDomcast(page, { trace: true });
await page.goto("https://myapp.com");
await cast.mark("landing");
await page.getByRole("button", { name: "Create workspace" }).click();
await cast.mark("workspace-created");
await cast.save("raw.dcast");
```

### Option D: Interactive human capture
```bash
domcast rec raw.dcast https://myapp.com --viewport 1280x800 --headed
```

## 2. Optimize, Tighten Pacing & Stitch Takes

```bash
# Dedup assets, transcode rasters to WebP, subset fonts to recorded codepoints
domcast opt raw.dcast -o opt.dcast --webp-quality 82 --keyframe-every 5s

# Squash idle pauses >1.5s and trim start/end
domcast edit opt.dcast -o tight.dcast --trim 0.5s..22.0s --compress-idle 1.5s

# Stitch separate takes into one seamless recording
domcast concat part1.dcast part2.dcast -o full.dcast
```

## 3. Sanitize & Swap Dummy Data (`patch --spec`)

`domcast patch` permanently rewrites every keyframe, mutation, input value, and optional trace payload before publishing. Create a reproducible `patches.json`:

```json
{
  "ops": [
    { "op": "redact",  "selector": ".api-key, [data-pii]", "placeholder": "••••-••••" },
    { "op": "replace", "match": "re:/\\$[0-9,]+\\.\\d{2}/", "with": "$48,920.00" },
    { "op": "remove",  "selector": ".toast-notification, .intercom-launcher" },
    { "op": "set",     "selector": ".plan-pro", "attr": "data-highlight", "value": "true", "range": ["3.0s", "7.5s"] }
  ]
}
```

Apply and verify zero residual PII/secrets:
```bash
domcast patch full.dcast -o clean.dcast --spec patches.json --dry-run --json
domcast patch full.dcast -o clean.dcast --spec patches.json --verify-no-pii
```
- Exit code `6` means `--verify-no-pii` detected residual email, JWT, API key, or card patterns. Inspect or broaden your rules and re-run.
- One-off inline flags also work: `--replace "real@corp.com=alex@acme.dev"`, `--replace "re:/sk-[A-Za-z0-9]{20,}/=sk-demo-redacted"`, `--redact ".api-key,[data-pii]"`, `--remove ".cookie-banner"`, `--set-attr ".pricing-card@data-featured=true"`, scoped with `--from 2.0s --to 6.5s`.

Inspect recorded timestamps, selectors, and markers before authoring tour steps:
```bash
domcast inspect clean.dcast --json --fields meta,clicks
domcast inspect clean.dcast --at 4.2s --boxes
```

## 4. Build a Custom Guided Walkthrough (`rect().screen` + `playUntil()`)

`domcast` supplies the headless primitive; you own 100% of the tooltip, beacon, spotlight, progress bar, and zoom chrome.

```ts
import { createPlayer } from "@domcast/player";

const player = await createPlayer(mountEl, {
  src: "./clean.dcast",
  fit: "contain",
  copyMode: true,
  syncAnimations: true,
});

const steps = [
  { at: 0,    end: 2400, selector: "#new-btn",    title: "Create a workspace", body: "Start from a clean project." },
  { at: 2400, end: 5600, selector: "#name-input", title: "Name it",            body: "Pick a slug for API URLs." },
  { at: 5600, end: 8200, selector: "#submit-btn", title: "Launch",             body: "Deploys globally in seconds." },
];

async function showStep(i) {
  const step = steps[i];
  await player.seek(step.at);
  positionOverlay(step);
  // Advance playback smoothly until the end of this step, then pause for the user
  await player.playUntil(step.end);
  positionOverlay(step);
}

function positionOverlay(step) {
  // screen coords are already scaled & offset relative to mountEl
  const r = player.rect(step.selector);
  if (!r || !r.visible) {
    beacon.hidden = true;
    return;
  }
  beacon.hidden = false;
  beacon.style.left = `${r.screen.x + r.screen.w / 2}px`;
  beacon.style.top = `${r.screen.y + r.screen.h / 2}px`;
  tooltip.style.left = `${r.screen.x + r.screen.w + 16}px`;
  tooltip.style.top = `${r.screen.y}px`;
  tooltipTitle.textContent = step.title;
  tooltipBody.textContent = step.body;
}
```

### Live Tour Iteration
```bash
domcast play clean.dcast --browser --wrapper ./tour.html --port 4173
```
Changes to `clean.dcast` or `tour.html` auto-reload immediately. When satisfied, ship it as a single offline file:
```bash
domcast export clean.dcast -o tour.html --wrapper ./tour.html
```

### Annotations Instead of Hard-Coded Steps
Keep tour copy in the recording as data, then render it however you like:
```bash
domcast annotate clean.dcast add --at 2.1s --dur 1.5s --kind callout --text "Create a workspace" --selector "#new-btn" --in-place
domcast annotate clean.dcast add --at 0s --kind chapter --text "Getting started" --in-place
domcast annotate clean.dcast list --json
```
```js
import { annotations } from "@domcast/player/extras";
const track = annotations(player);
for (const a of track.list()) addStep(a);                    // { id, t, dur?, kind, text, target?, meta? }
track.on((a) => showTooltip(a.text, a.target?.sel ? player.rect(a.target.sel) : null));
```
`edit` and `concat` move annotations with the timeline.

See `examples/guided-tour/` for a complete ~120-line forkable implementation with Next/Back, step progress, beacon, tooltip, and smooth zoom.
