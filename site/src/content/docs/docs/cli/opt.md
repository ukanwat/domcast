---
title: opt
description: Make a file smaller.
sidebar:
  order: 10
---

Deduplicates assets, converts PNG/JPEG to WebP, subsets fonts to the characters the recording
uses, and rebalances keyframes (which sets how fast random seeking is). `rec --opt` and
`stop --opt` run it for you. `--dry-run` prints the before/after numbers without writing.

## Examples

```sh
domcast opt raw.dcast -o small.dcast --json
domcast opt raw.dcast --in-place --webp-quality 75 --keyframe-every 5s
domcast opt raw.dcast --dry-run --json      # {"bytes_before": …, "bytes_after": …, "stats": {…}}
```

## Reference

```text
$ domcast opt --help
Optimize a .dcast archive (dedup, WebP, font subsetting, keyframes); never makes it bigger

Usage: domcast opt [OPTIONS] <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
          Emit machine-readable JSON only to stdout
  -o, --out <OUT>
          Output .dcast path
      --in-place
          Modify the input file in place
          Suppress non-error progress output on stderr
      --no-fonts
          Skip Unicode font subsetting
          Enable verbose diagnostic logging on stderr
          Allow overwriting existing output files
      --no-webp
          Skip PNG/JPEG to WebP transcoding
          Explicit path to domcast TOML config file
      --webp-quality <WEBP_QUALITY>
          WebP quality hint (0..=100)
          Write recordings with the timeline as plain gzipped JSON, which players and tools before 1.1 read too (bigger files)
      --keyframe-every <KEYFRAME_EVERY>
          Periodic keyframe interval (e.g. 5s; 0 disables)
      --strip-provenance
          Strip original source URLs (`origUrl`) from asset table
      --dry-run
          Preview optimization stats without writing output
          Print help
```
