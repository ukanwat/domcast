---
title: search
description: Find text anywhere in the timeline.
sidebar:
  order: 6
---

Text in a `.dcast` is text, so you can search every state the page was in, not just the
current frame. On the command line it's `inspect --search`; over MCP it's the `search` tool;
in the browser it's `player.search(query)` (and the search button on `<domcast-player search>`).
Each hit is a time, a node id and a snippet. Typed input values are included as they were at
each moment, so a half-typed word shows up as a separate hit.

## Examples

```sh
domcast inspect demo.dcast --search "Internal Server Error"
domcast inspect demo.dcast --search "review" --json
# [{"t_ms": 7401, "node_id": 31, "snippet": "Ask a friend to review"}, …]
```

```js
const hits = document.querySelector("domcast-player").player.search("review");
await player.seek(hits[0].ms);
```
