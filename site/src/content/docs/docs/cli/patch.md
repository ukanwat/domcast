---
title: patch
description: Rewrite or redact the file.
sidebar:
  order: 7
---

Changes the recording itself: every keyframe, mutation, input value and trace, so the change
holds at every point in the timeline and the original text is no longer in the file. Ops:
`--replace` (plain or `re:/pattern/flags`), `--set-text`, `--set-attr`, `--remove`, `--redact`,
`--blur`, `--redact-regex`; limit them in time with `--range`/`--from`/`--to`; or put them in a
JSON file with `--spec`. `--blur` redacts and also writes a blur filter into the element's inline
style, so it shows blurred in every player and export. `--dry-run` reports match counts per op. `--verify-no-pii` exits 6 if
the output still contains something that looks like an email, JWT, API key or card number, or has a
field that is redacted at only some moments. Text the same run wrote, such as the
`alex@example.com` of the first example, doesn't count.

Selector rules follow the page's state: an element that matches at any moment is redacted
everywhere it appears, including copies added later by re-renders. A redacted element keeps its
box and loses its content.

Text rules (`--redact-regex`, `--replace`) work on fields over time: if a text, attribute or form
value matches at any moment, it is rewritten at every moment, so each keystroke of a typed value
goes, also in elements that mirror the typing by replacing their text or markup. Copies of 4 or
more characters of a typed secret go wherever they are ("No results for jane.do"). Text drawn on a
canvas or in a video, and a value that was never finished, can't be matched: use `--redact` with a
selector for those.

## Examples

```sh
domcast patch demo.dcast -o clean.dcast --replace "me@work.com=alex@example.com" --verify-no-pii
domcast patch demo.dcast -o clean.dcast --replace "re:/sk-[A-Za-z0-9]{20,}/=sk-redacted"
domcast patch demo.dcast -o clean.dcast --remove ".cookie-banner" --set-text "h1=my list"
domcast patch demo.dcast --redact ".api-key" --dry-run --json
```

Check the result the same way you'd check any file: `domcast inspect clean.dcast --search "me@work.com"`
should find nothing.

## Reference

```text
$ domcast patch --help
Rewrite or permanently redact DOM nodes, attributes, inputs, and traces

Usage: domcast patch [OPTIONS] <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
  -o, --out <OUT>                    Output .dcast path
      --in-place                     Modify the input file in place
      --redact <REDACT>              Redact matching CSS selector(s)
      --redact-regex <REDACT_REGEX>  Redact regex pattern matches across DOM/inputs/traces
      --blur <BLUR>                  Redact matching CSS selector(s) and blur them (a blur filter in their inline style)
      --remove <REMOVE>              Remove matching CSS selector(s)
      --set-text <SET_TEXT>          Replace text inside selector (`selector=value`)
      --set-attr <SET_ATTR>          Set attribute on selector (`selector@attr=value`)
      --replace <REPLACE>            Global replacement (`match=replacement`, supports `re:/pattern/[i]=replacement`)
      --insert <INSERT>              Insert HTML at matching elements (`selector@append=<html>`; also `prepend`, `before`, `after`)
      --add-css <FILE>               Add a stylesheet file to every page (a `<style>` at the end of `<head>`)
      --range <RANGE>                Restrict patch ops to timestamp range (`start..end`)
      --from <FROM>                  Restrict patch ops from start timestamp
      --to <TO>                      Restrict patch ops until end timestamp
      --spec <SPEC>                  Declarative patches.json spec file
      --verify-no-pii                Fail with exit code 6 if residual email/JWT/API key/card patterns remain
      --dry-run                      Compute match counts without writing output
```
