# Changing a file: `patch`, `edit`, `concat`, `opt`

All four read a `.dcast` and write a new one (`-o`) or `--in-place`. Nothing is re-encoded.

## `patch`

Rewrites the recording itself. A change holds at every point in the timeline, and the original
content is gone from the file (not hidden).

| Op | Form | Effect |
|---|---|---|
| `--replace` | `"old=new"` or `"re:/pattern/flags=new"` | text replacement in every field |
| `--redact-regex` | `"pattern"` | matches become a placeholder |
| `--redact` | `"css selector"` | matching elements keep their box and lose their content |
| `--blur` | `"css selector"` | like `--redact`, plus `filter: blur(6px) !important` in the element's inline style, so every player and export shows it blurred |
| `--remove` | `"css selector"` | matching elements are dropped |
| `--set-text` | `"selector=text"` | replace the text inside matching elements |
| `--set-attr` | `"selector@attr=value"` | set an attribute on matching elements |
| `--insert` | `"selector@append=<html>"` (or `prepend`, `before`, `after`) | add new UI at every matching element, for as long as it is in the page, through re-renders |
| `--add-css` | `mock.css` | add a stylesheet to the page |
| `--range` / `--from` / `--to` | `2s..6s` | limit the ops to a time window |
| `--spec` | `patches.json` | the same ops as JSON |

`--dry-run --json` reports match counts per op. `--verify-no-pii` exits 6 if the output still
contains anything that looks like an email, JWT, API key or card number, matches one of the
run's own text patterns, or has a field that is redacted at only some moments; text the same run wrote (the `--replace` value) doesn't count.
`--replace 'preset:pii=[REDACTED]'` uses those detectors as the match.

To mock a feature in an existing recording, write the UI with the page's own classes and CSS
variables (read them with `inspect --at 2s --selector … --raw-html`), then
`domcast patch app.dcast -o mock.dcast --insert "#side@append=$(cat panel.html)" --add-css panel.css`.
Images must be `data:` URLs; scripts are dropped. Insert before `opt` (it drops unused glyphs).

How matching works:
- **Selector rules follow the page's state.** An element that matches at any moment (in the
  range, if given) is in scope everywhere it appears, including copies a re-render adds later
  and everything ever inside it. Supported: tag, `#id`, `.class`, attribute selectors
  (`[a]`, `[a=v]`, `^=`, `$=`, `*=`, `~=`), descendant and `>` combinators, lists. Anything else
  is exit 2, never a silent zero-match.
- **Text rules work per field** (a node's text, each attribute, a form value). If a rule matches
  a field at any moment, that field is rewritten at every moment, so keystroke prefixes of a
  typed secret go too, also in an element that mirrors the typing by replacing its text or
  markup. Copies of 4 or more characters of a typed secret go wherever they are ("No results for
  jane.do"). Not covered: text drawn on a canvas or in a video, and a value that was never
  finished (it never matched); use `--redact` with a selector for those. Matching also sees decoded forms (HTML entities, percent-encoding, URL
  parts). Without a selector, text rules also cover console/network traces, markers, titles,
  URLs, stylesheets and annotation text.
- A redacted element keeps only layout attributes (`class`, `style`, `id`, `width`, `height`,
  `role`, `type`, …); its links, `data-*`, `srcset`, ARIA text, media sources and canvas/video
  bitmaps are dropped.

`patches.json`:

```json
{
  "ops": [
    { "op": "redact",  "selector": ".api-key, [data-pii]", "placeholder": "••••" },
    { "op": "replace", "match": "re:/\\$[0-9,]+\\.\\d{2}/", "with": "$1,000.00" },
    { "op": "remove",  "selector": ".toast" },
    { "op": "set",     "selector": ".plan", "attr": "data-plan", "value": "pro", "range": [3000, 7500] },
    { "op": "insert",  "selector": "#side", "position": "append", "html": "<section>…</section>" }
  ]
}
```

The same file is accepted by `rec --redact` and `rec --stream --redact`, without `insert`.

## `edit`

```bash
domcast edit in.dcast -o out.dcast --trim 1s..10s           # keep only this window
domcast edit in.dcast -o out.dcast --cut 2s..3s --cut 5s..6s
domcast edit in.dcast -o out.dcast --compress-idle 1.5s     # pauses over 1.5 s become 0.5 s
domcast edit in.dcast -o out.dcast --speed 1.5x --speed 8s..11s=2.5x
domcast edit in.dcast -o out.dcast --audio voice.ogg --audio-offset 1s
domcast edit in.dcast -o out.dcast --mute
domcast edit in.dcast --cut 2s..3s --dry-run --json         # {"duration_ms": …}
```

`--compress-idle T` shortens each pause longer than T to a third of T, at most 0.5 s.
Annotations, markers, animations, video and audio move with the timeline: at 2x they all run twice as fast.

## `concat`

```bash
domcast concat a.dcast b.dcast c.dcast -o all.dcast --json
```

Joins recordings in order into one timeline; each keeps its own pages.

## `opt`

```bash
domcast opt raw.dcast -o small.dcast --json
domcast opt raw.dcast --dry-run --json        # {"bytes_before", "bytes_after", "kept_input", "stats": {…}}
```

Dedupes assets, converts opaque sRGB PNGs to lossless WebP (`--no-webp` to skip;
`--webp-quality`), subsets fonts to the characters used when that loses no layout tables
(`--no-fonts` to skip), sets the keyframe interval (`--keyframe-every 5s`; `0` disables), and
`--strip-provenance` drops original asset URLs. A transform is kept only if it makes the file
smaller; if none does, the input is written unchanged (`kept_input: true`).

## Examples

```bash
# Replace a real email with a placeholder, check nothing PII-shaped is left, confirm it's gone
domcast patch run.dcast -o share.dcast --replace "me@work.com=alex@example.com" --verify-no-pii --json
domcast inspect share.dcast --search "me@work.com" --json        # []

# Remove a cookie banner and blank out account numbers during one part of the recording
domcast patch run.dcast -o clean.dcast --remove ".cookie-banner" --redact ".account-number" --range 4s..12s

# Change a version string everywhere it appears
domcast patch run.dcast -o v2.dcast --replace 're:/^1\.5\.0$/=1.6.0'

# Keep the part between two markers
domcast edit run.dcast -o part.dcast --trim 3.1s..9.8s
```
