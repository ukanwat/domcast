# domcast-format

The `.dcast` format in Rust: container codec, schema types, sanitizer, state reconstruction at any
time, inspection, annotations, retiming and structural verification. The format itself is specified
in [SCHEMA.md](https://github.com/ukanwat/domcast/blob/main/SCHEMA.md).

Part of [domcast](https://github.com/ukanwat/domcast), which records web pages to files that are
still web pages. The Rust API serves the `domcast` command and may change between versions; the file
format is what stays stable.
