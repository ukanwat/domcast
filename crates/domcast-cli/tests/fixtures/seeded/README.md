Pages seeded with the marker `S3CRETZQ-*` in every channel a recording can carry (title, URL
query, attributes, form values, typed values, text, CSS and SVG assets, asset URLs, console,
network, click locators). From the v1 review's privacy repro. `raw.dcast` is `index.html`
recorded with `--trace` by 56d28b9 (no redaction). `rules.json` redacts the marker everywhere
and the `.secret` selector. Used by `tests/privacy.rs`: nothing domcast writes or sends after
redaction may contain the marker.

`mirror.html` types an address and a name and copies them the ways pages do (a text node replaced
on every key, one updated in place, re-rendered markup, a hint, the title, the URL, the console).
