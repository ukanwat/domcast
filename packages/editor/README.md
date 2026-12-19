# domcast editor

A static page for `.dcast` recordings: open one (file picker or drop), preview it with
`@domcast/player`, trim, redact (PII preset, text or regex, CSS selector), undo, export.
Edits run in `@domcast/core`, the CLI's `edit`/`patch`/`redact` code compiled to WebAssembly,
so an edit here equals the same `domcast` command. Nothing is uploaded.

`pnpm build` writes `dist/` (serve it from anywhere). The Chrome extension ships the same
files as `editor.html` and opens `editor.html?id=<recording>` after Stop.
