# domcast

> **An open, self-contained, script-free DOM recording format (`.dcast`), Rust CLI toolchain, and ≤15 KB headless browser player — the `asciinema` and `ffmpeg` of the web.**

- **100% offline & self-contained:** DOM, Shadow DOM, `adoptedStyleSheets`, CSS, subsetted web fonts, WebP images, canvas frames, and optional Opus audio packed in one tiny binary `.dcast` file (~100–300 KB vs 20–50 MB MP4).
- **Non-opinionated primitive:** Zero hardcoded tooltips, window frames, or cloud lock-in. Drive deterministically from normal HTML/CSS/React, Remotion, `cinetic`, or headless 60fps MP4 rendering via `player.seek(ms)`, `player.rect(sel)`, `player.injectCSS()`, and `player.onFrame()`.
- **Built for both humans and AI coding agents:** Pristine `stdout`/`stderr`, `--json`, semantic exit codes, non-blocking `start`/`mark`/`stop` recording sessions, 3-level token-safe `inspect`, file-level PII redaction (`domcast patch --verify-no-pii`), and an installable `SKILL.md` (`domcast skill install`).

See [DESIGN.md](DESIGN.md), [CLI-AND-API.md](CLI-AND-API.md), and [SCHEMA.md](SCHEMA.md).

## License
MIT
