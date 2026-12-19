# Fixtures

Real recordings made with the `domcast` CLI (`domcast rec <url> -o <name>.dcast`, headless Chrome):

| File | Source | Recorded with |
| --- | --- | --- |
| `todo.dcast` | `pages/todo.html`, served locally | `--duration 3s --viewport 800x600` |
| `dashboard.dcast` | `pages/dashboard.html`, served locally | `--duration 3s --viewport 1024x700` |
| `nav.dcast` | `pages/nav.html` → `dashboard.html` (navigation, console, network) | `--duration 4s --trace` |
| `article.dcast` | `pages/article.html` + `article.css`, an SVG, two PNGs and a JPEG, all written for this suite | `--duration 3s` |
| `mirror.dcast` | `pages/mirror.html` (typing copied by the page as it goes) | `--duration 4s --viewport 800x600 --trace --no-platform-fonts` |

The pages contain fake emails, keys, JWTs and card numbers on purpose, so PII redaction has something to find.

All pages and images here are our own (MIT, like the rest of the repo); nothing is recorded from third-party sites.

To re-record, serve `pages/` (for example `python3 -m http.server 8765` inside it) and run `CHROME_NO_SANDBOX=1 domcast rec http://127.0.0.1:8765/todo.html -o todo.dcast --duration 3s --viewport 800x600`. Do the same for the others.
