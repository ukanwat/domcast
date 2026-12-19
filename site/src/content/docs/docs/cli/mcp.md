---
title: mcp and skill
description: The same tools for agents.
sidebar:
  order: 13
---

`domcast mcp` serves the CLI as MCP tools over stdio. Tool results are the CLI's `--json` output.
Tools: `record_start`, `record_mark`, `record_stop`, `inspect`, `diff`, `annotate`, `search`, `patch`,
`export`. Arguments are data, never flags, and file paths stay inside the server's working
directory (or `DOMCAST_MCP_ROOT`).

`domcast skill install` writes the bundled SKILL.md (a cheatsheet of commands, flags and exit codes)
into an agent's skill folder; `domcast skill show` prints it.

## Examples

MCP client config (Claude Code, Cursor, and others use this shape):

```json
{
  "mcpServers": {
    "domcast": { "command": "domcast", "args": ["mcp"] }
  }
}
```

```sh
claude mcp add domcast -- domcast mcp
domcast skill install                    # claude, codex, cursor, agy
domcast skill install --agent claude
domcast skill show
```

## Reference

```text
$ domcast mcp --help
Serve the domcast tools over MCP on stdio (record_start/mark/stop, inspect, search, patch, export)

Usage: domcast mcp [OPTIONS]

Options:
```

```text
$ domcast skill install --help
Install SKILL.md and references/ into agent skill directories

Usage: domcast skill install [OPTIONS]

Options:
      --agent <AGENT>    Target agent(s): claude, codex, cursor, agy, or all [default: all]
      --dir <DIR>        Custom install directory override
```

```text
$ domcast skill show --help
Print embedded SKILL.md to stdout

Usage: domcast skill show [OPTIONS]

Options:
```
