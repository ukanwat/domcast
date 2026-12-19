Pages seeded with the marker `S3CRETZQ-*` in every channel a recording can carry (title, URL
query, attributes, form values, typed values, text, CSS and SVG assets, asset URLs, console,
network, click locators). From the v1 review's privacy repro. `raw.dcast` is `index.html`
recorded with `--trace` by 56d28b9 (no redaction). `rules.json` redacts the marker everywhere
and the `.secret` selector. Used by `tests/privacy.rs`: nothing domcast writes or sends after
redaction may contain the marker.
