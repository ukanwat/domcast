# Fixtures

Real recordings made with the `domcast` CLI (`domcast rec <url> -o <name>.dcast`, headless Chrome):

| File | Source | Recorded with |
| --- | --- | --- |
| `todo.dcast` | `pages/todo.html`, served locally | `--duration 3s --viewport 800x600` |
| `dashboard.dcast` | `pages/dashboard.html`, served locally | `--duration 3s --viewport 1024x700` |
| `nav.dcast` | `pages/nav.html` → `dashboard.html` (navigation, console, network) | `--duration 4s --trace` |
| `wiki.dcast` | https://en.wikipedia.org/wiki/WebAssembly (177 assets: CSS, SVG, PNG) | `--duration 3s` |

The pages contain fake emails, keys, JWTs and card numbers on purpose, so PII redaction has something to find.

`wiki.dcast` contains Wikipedia content, licensed CC BY-SA 4.0 (https://en.wikipedia.org/wiki/WebAssembly).

To re-record, serve `pages/` (for example `python3 -m http.server 8765` inside it) and run `CHROME_NO_SANDBOX=1 domcast rec http://127.0.0.1:8765/todo.html -o todo.dcast --duration 3s --viewport 800x600`. Do the same for the others.
