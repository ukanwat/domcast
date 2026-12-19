# site

The project page: plain static files, no build step. All URLs are relative, so it works at `/` and under a
prefix such as `/domcast/` (a request for `/domcast` without the trailing slash is redirected to `/domcast/`).

- `index.html`, `style.css`, `main.js`: the page
- `assets/player.min.js`: `packages/player/dist/player.min.js`, copied by `make.sh`
- `rec/`: recordings and the `inspect` output shown on the page, all written by the CLI
- `recordings/make.sh`: rebuilds `assets/`, `rec/` and `docs/media/demo.gif` (needs Chrome, node, network)

Preview:

```sh
python3 -m http.server 8000 --directory site          # http://127.0.0.1:8000/
```

Nothing here is deployed automatically.
