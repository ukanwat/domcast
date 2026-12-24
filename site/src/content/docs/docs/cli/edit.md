---
title: edit
description: Change the timeline.
sidebar:
  order: 8
---

Trims, cuts, speeds up, squeezes idle pauses, and adds or strips audio. Nothing is re-encoded:
it's the same events on a new clock. Everything that runs follows it: at 2x, animations, video and
attached audio play twice as fast.

## Examples

```sh
domcast edit demo.dcast -o short.dcast --trim 1s..10s
domcast edit demo.dcast -o short.dcast --cut 2s..3s --cut 5s..6s
domcast edit demo.dcast -o short.dcast --compress-idle 0.8s --speed 1.5x
domcast edit demo.dcast -o short.dcast --speed 8s..11s=2.5x
domcast edit demo.dcast --cut 2s..3s --dry-run --json      # {"duration_ms": …}
```

## Reference

```text
$ domcast edit --help
Non-destructive timeline surgery (trim, cut, compress idle, speed, audio)

Usage: domcast edit [OPTIONS] <INPUT>

Arguments:
  <INPUT>  Input .dcast archive

Options:
  -o, --out <OUT>                      Output .dcast path
      --in-place                       Modify the input file in place
      --trim <TRIM>                    Keep only time window `start..end`
      --cut <CUT>                      Remove time window `start..end` (repeatable)
      --compress-idle <COMPRESS_IDLE>  Compress idle pauses longer than duration (e.g. 1.5s)
      --speed <SPEED>                  Speed multiplier (`1.25x` or `8.0s..11.0s=2.5x`, repeatable)
      --audio <AUDIO>                  Attach an audio file
      --audio-offset <AUDIO_OFFSET>    Start offset for attached audio track (e.g. 1.0s)
      --mute                           Strip all audio tracks
      --dry-run                        Preview edited duration without writing output
```
