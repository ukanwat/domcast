//! `domcast mcp`: a stdio MCP server (newline-delimited JSON-RPC 2.0).
//!
//! Every tool runs this same binary with the matching subcommand and `--json`, so a tool result
//! is byte-for-byte the CLI's `--json` output (success envelope or self-correcting error).

use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::process::Command;

const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Clone, Copy)]
enum Arg {
    /// Positional argument.
    Pos,
    /// Positional arguments, one per array item.
    PosMany,
    /// `--flag <value>` (string or number).
    Opt(&'static str),
    /// `--flag` when true.
    Flag(&'static str),
    /// `--flag <v>` repeated for each array item.
    Many(&'static str),
    /// `--flag <json>` (any JSON value, passed serialized).
    Json(&'static str),
}

struct Tool {
    name: &'static str,
    description: &'static str,
    subcommand: &'static [&'static str],
    /// (property, JSON schema type, description, mapping, required)
    params: &'static [(&'static str, &'static str, &'static str, Arg, bool)],
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "record_start",
        description: "Start a background browser recording (returns immediately). Launches Chrome, or attaches to an existing browser with `cdp` (+ `target` to pick a tab).",
        subcommand: &["start"],
        params: &[
            ("url", "string", "Page to open (omit to record an attached tab as is)", Arg::Pos, false),
            ("cdp", "string", "Existing browser CDP endpoint: port, http:// or ws:// URL", Arg::Opt("--cdp"), false),
            ("target", "string", "Tab on `cdp`: target id or URL/title substring", Arg::Opt("--target"), false),
            ("session", "string", "Session id (auto-assigned if omitted)", Arg::Opt("--session"), false),
            ("viewport", "string", "Viewport WxH, e.g. 1280x800", Arg::Opt("--viewport"), false),
            ("dpr", "number", "Device pixel ratio", Arg::Opt("--dpr"), false),
            ("color_scheme", "string", "light or dark", Arg::Opt("--color-scheme"), false),
            ("trace", "boolean", "Capture console and network trace", Arg::Flag("--trace"), false),
        ],
    },
    Tool {
        name: "record_mark",
        description: "Add a named step/chapter marker to a running recording.",
        subcommand: &["mark"],
        params: &[
            ("name", "string", "Marker name (slug)", Arg::Pos, true),
            ("label", "string", "Human-readable step label", Arg::Opt("--label"), false),
            ("selector", "string", "CSS selector of the element the step is about", Arg::Opt("--selector"), false),
            ("data", "object", "Arbitrary JSON metadata", Arg::Json("--data"), false),
            ("session", "string", "Session id (default: the only running session)", Arg::Opt("--session"), false),
        ],
    },
    Tool {
        name: "record_stop",
        description: "Stop a background recording and save the .dcast file.",
        subcommand: &["stop"],
        params: &[
            ("out", "string", "Output .dcast path", Arg::Opt("--out"), false),
            ("session", "string", "Session id", Arg::Opt("--session"), false),
            ("opt", "boolean", "Optimize after saving", Arg::Flag("--opt"), false),
            ("verify", "boolean", "Verify invariants after saving", Arg::Flag("--verify"), false),
            ("force", "boolean", "Overwrite an existing output", Arg::Flag("--force"), false),
        ],
    },
    Tool {
        name: "inspect",
        description: "Token-safe inspection of a .dcast: summary (no options), DOM at a time (`at` [+ `selector`, `boxes`, `depth`]), diff (`diff`: 't1..t2'), console, network or a Playwright test.",
        subcommand: &["inspect"],
        params: &[
            ("file", "string", ".dcast file", Arg::Pos, true),
            ("at", "string", "Time, e.g. 4.2s or 4200ms", Arg::Opt("--at"), false),
            ("selector", "string", "CSS selector to focus on (with `at`)", Arg::Opt("--selector"), false),
            ("boxes", "boolean", "Include element boxes (with `at`)", Arg::Flag("--boxes"), false),
            ("depth", "integer", "DOM depth (with `at`)", Arg::Opt("--depth"), false),
            ("diff", "string", "Time range t1..t2", Arg::Opt("--diff"), false),
            ("console", "boolean", "Console log entries", Arg::Flag("--console"), false),
            ("network", "boolean", "Network entries", Arg::Flag("--network"), false),
            ("to_playwright", "boolean", "Generate a Playwright test", Arg::Flag("--to-playwright"), false),
        ],
    },
    Tool {
        name: "diff",
        description: "Semantic diff of two recordings (or two moments of one): added/removed/changed elements (matched by id, test id, role + accessible name, not node ids), text, form state, assets and stylesheets. Read `identical`, then `summary`, then `changes`.",
        subcommand: &["diff"],
        params: &[
            ("a", "string", "Recording A (before)", Arg::Pos, true),
            ("b", "string", "Recording B (after); may equal `a` with different times", Arg::Pos, true),
            ("at_a", "string", "Moment of A, e.g. 3s (default: final state)", Arg::Opt("--at-a"), false),
            ("at_b", "string", "Moment of B (default: final state)", Arg::Opt("--at-b"), false),
            ("max_changes", "integer", "Cap on listed DOM changes (default 200)", Arg::Opt("--max-changes"), false),
        ],
    },
    Tool {
        name: "annotate",
        description: "Data-only annotations on a recording's timeline (note | chapter | callout). `action`: add (needs `at` and `text`, plus `out` or `in_place`), list, or rm (needs `ids`, plus `out` or `in_place`).",
        subcommand: &["annotate"],
        params: &[
            ("file", "string", ".dcast file", Arg::Pos, true),
            ("action", "string", "add | list | rm", Arg::Pos, true),
            ("ids", "array", "Annotation ids to remove (rm)", Arg::PosMany, false),
            ("at", "string", "Start time, e.g. 3.2s (add)", Arg::Opt("--at"), false),
            ("dur", "string", "Duration, e.g. 2s (add)", Arg::Opt("--dur"), false),
            ("kind", "string", "note | chapter | callout (add; list filter)", Arg::Opt("--kind"), false),
            ("text", "string", "Annotation text (add)", Arg::Opt("--text"), false),
            ("target", "string", "Target node id at `at`, e.g. n42 (add)", Arg::Opt("--target"), false),
            ("selector", "string", "Target CSS selector (add)", Arg::Opt("--selector"), false),
            ("id", "string", "Explicit annotation id (add)", Arg::Opt("--id"), false),
            ("meta", "object", "Free-form JSON metadata (add)", Arg::Json("--meta"), false),
            ("range", "string", "Only annotations active in start..end (list)", Arg::Opt("--range"), false),
            ("out", "string", "Output .dcast (add/rm)", Arg::Opt("--out"), false),
            ("in_place", "boolean", "Rewrite the input (add/rm)", Arg::Flag("--in-place"), false),
            ("dry_run", "boolean", "Report without writing (add/rm)", Arg::Flag("--dry-run"), false),
            ("force", "boolean", "Overwrite an existing output", Arg::Flag("--force"), false),
        ],
    },
    Tool {
        name: "search",
        description: "Find text across the whole recording timeline (time, node id, snippet per hit).",
        subcommand: &["inspect"],
        params: &[
            ("file", "string", ".dcast file", Arg::Pos, true),
            ("query", "string", "Text to search for", Arg::Opt("--search"), true),
        ],
    },
    Tool {
        name: "patch",
        description: "Rewrite or permanently redact a .dcast (every keyframe, mutation, input and trace).",
        subcommand: &["patch"],
        params: &[
            ("file", "string", "Input .dcast", Arg::Pos, true),
            ("out", "string", "Output .dcast (or use in_place)", Arg::Opt("--out"), false),
            ("in_place", "boolean", "Overwrite the input", Arg::Flag("--in-place"), false),
            ("redact", "array", "Selectors whose text is redacted", Arg::Many("--redact"), false),
            ("redact_regex", "array", "Regexes redacted everywhere", Arg::Many("--redact-regex"), false),
            ("blur", "array", "Selectors to blur", Arg::Many("--blur"), false),
            ("remove", "array", "Selectors to remove", Arg::Many("--remove"), false),
            ("set_text", "array", "'selector=text' replacements", Arg::Many("--set-text"), false),
            ("set_attr", "array", "'selector@attr=value' replacements", Arg::Many("--set-attr"), false),
            ("replace", "array", "'match=replacement' everywhere ('re:/x/=y'; 'preset:pii=[REDACTED]')", Arg::Many("--replace"), false),
            ("range", "string", "Limit to time range start..end", Arg::Opt("--range"), false),
            ("verify_no_pii", "boolean", "Fail (policy gate) if PII remains", Arg::Flag("--verify-no-pii"), false),
            ("dry_run", "boolean", "Report what would change", Arg::Flag("--dry-run"), false),
            ("force", "boolean", "Overwrite an existing output", Arg::Flag("--force"), false),
        ],
    },
    Tool {
        name: "export",
        description: "Export a .dcast to a standalone .html, .mp4, .webm, .gif or Markdown guide (.md), chosen by the output extension.",
        subcommand: &["export"],
        params: &[
            ("file", "string", "Input .dcast", Arg::Pos, true),
            ("out", "string", "Output path (.html/.mp4/.webm/.gif/.md)", Arg::Opt("--out"), true),
            ("wrapper", "string", "Scene HTML wrapper for video export", Arg::Opt("--wrapper"), false),
            ("fps", "integer", "Video frame rate", Arg::Opt("--fps"), false),
            ("size", "string", "Video size WxH", Arg::Opt("--size"), false),
            ("dpr", "number", "Video device pixel ratio", Arg::Opt("--dpr"), false),
            ("title", "string", "HTML page title", Arg::Opt("--title"), false),
            ("autoplay", "boolean", "HTML autoplay", Arg::Flag("--autoplay"), false),
            ("loop", "boolean", "HTML loop", Arg::Flag("--loop"), false),
            ("copy_mode", "boolean", "HTML copy mode", Arg::Flag("--copy-mode"), false),
            ("at", "string", "Freeze this moment as a static, script-free page (.html only), e.g. 3.2s", Arg::Opt("--at"), false),
            ("viewport", "string", "EXPERIMENTAL: replay at another viewport WxH (.html only)", Arg::Opt("--viewport"), false),
            ("theme", "string", "EXPERIMENTAL: replay as light or dark (.html only)", Arg::Opt("--theme"), false),
            ("force", "boolean", "Overwrite an existing output", Arg::Flag("--force"), false),
        ],
    },
];

fn tool_list() -> Value {
    let tools: Vec<Value> = TOOLS
        .iter()
        .map(|t| {
            let mut props = serde_json::Map::new();
            let mut required = Vec::new();
            for (name, ty, desc, arg, req) in t.params {
                let mut schema = json!({ "type": ty, "description": desc });
                if matches!(arg, Arg::Many(_) | Arg::PosMany) {
                    schema["items"] = json!({ "type": "string" });
                }
                props.insert((*name).to_string(), schema);
                if *req {
                    required.push(*name);
                }
            }
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": { "type": "object", "properties": props, "required": required },
            })
        })
        .collect();
    json!({ "tools": tools })
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Builds the CLI argv for a tool call, or an argument error message.
fn argv(tool: &Tool, args: &Value) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = tool.subcommand.iter().map(|s| s.to_string()).collect();
    out.push("--json".into());
    for (name, _, _, arg, required) in tool.params {
        let Some(v) = args.get(*name).filter(|v| !v.is_null()) else {
            if *required {
                return Err(format!("missing required argument '{name}'"));
            }
            continue;
        };
        let bad = || format!("argument '{name}' has the wrong type");
        match arg {
            Arg::Pos => out.push(scalar(v).ok_or_else(bad)?),
            Arg::PosMany => match v {
                Value::Array(a) => {
                    for i in a {
                        out.push(scalar(i).ok_or_else(bad)?);
                    }
                }
                other => out.push(scalar(other).ok_or_else(bad)?),
            },
            Arg::Opt(flag) => {
                out.push((*flag).into());
                out.push(scalar(v).ok_or_else(bad)?);
            }
            Arg::Flag(flag) => {
                if v.as_bool().ok_or_else(bad)? {
                    out.push((*flag).into());
                }
            }
            Arg::Many(flag) => {
                let items: Vec<String> = match v {
                    Value::Array(a) => a.iter().map(|i| scalar(i).ok_or_else(bad)).collect::<Result<_, _>>()?,
                    other => vec![scalar(other).ok_or_else(bad)?],
                };
                for item in items {
                    out.push((*flag).into());
                    out.push(item);
                }
            }
            Arg::Json(flag) => {
                out.push((*flag).into());
                out.push(v.to_string());
            }
        }
    }
    Ok(out)
}

fn call_tool(params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let tool = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or((-32602, format!("unknown tool '{name}'")))?;
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let argv = match argv(tool, &args) {
        Ok(a) => a,
        Err(msg) => {
            let envelope = json!({ "ok": false, "error": {
                "code": "BAD_TOOL_ARGUMENTS", "message": msg,
                "hint": "Check the tool's inputSchema from tools/list.", "retryable": false } });
            return Ok(tool_result(&envelope.to_string(), true));
        }
    };
    let exe = std::env::current_exe().map_err(|e| (-32603, e.to_string()))?;
    let out = Command::new(exe)
        .args(&argv)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| (-32603, format!("failed to run domcast: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let text = if stdout.is_empty() {
        json!({ "ok": out.status.success(), "stderr": String::from_utf8_lossy(&out.stderr).trim() }).to_string()
    } else {
        stdout
    };
    Ok(tool_result(&text, !out.status.success()))
}

fn tool_result(text: &str, is_error: bool) -> Value {
    let mut result = json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    });
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
        result["structuredContent"] = v;
    }
    result
}

fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "domcast", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Record, inspect, redact and export web UI recordings (.dcast). Tool results are the domcast CLI's --json output.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tool_list()),
        "tools/call" => call_tool(&params),
        _ if id.is_none() => return None, // notifications (e.g. notifications/initialized)
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    let id = id?;
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    })
}

/// Serves MCP over stdin/stdout until stdin closes. Logs go to stderr only.
pub fn serve() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
        };
        if let Some(reply) = reply {
            let _ = writeln!(stdout, "{reply}");
            let _ = stdout.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_tool_arguments_to_cli_flags() {
        let patch = TOOLS.iter().find(|t| t.name == "patch").unwrap();
        let a = argv(patch, &json!({ "file": "a.dcast", "out": "b.dcast", "redact": [".email", "#key"], "dry_run": true, "force": false })).unwrap();
        assert_eq!(a, ["patch", "--json", "a.dcast", "--out", "b.dcast", "--redact", ".email", "--redact", "#key", "--dry-run"]);
        let mark = TOOLS.iter().find(|t| t.name == "record_mark").unwrap();
        let a = argv(mark, &json!({ "name": "s1", "data": { "k": 1 } })).unwrap();
        assert_eq!(a, ["mark", "--json", "s1", "--data", r#"{"k":1}"#]);
        assert!(argv(mark, &json!({})).is_err());
        let ann = TOOLS.iter().find(|t| t.name == "annotate").unwrap();
        let a = argv(ann, &json!({ "file": "a.dcast", "action": "rm", "ids": ["a1", "a2"], "in_place": true })).unwrap();
        assert_eq!(a, ["annotate", "--json", "a.dcast", "rm", "a1", "a2", "--in-place"]);
        let a = argv(ann, &json!({ "file": "a.dcast", "action": "add", "at": "1s", "text": "Hi", "meta": { "n": 1 }, "out": "b.dcast" })).unwrap();
        assert_eq!(a, ["annotate", "--json", "a.dcast", "add", "--at", "1s", "--text", "Hi", "--meta", r#"{"n":1}"#, "--out", "b.dcast"]);
        let diff = TOOLS.iter().find(|t| t.name == "diff").unwrap();
        let a = argv(diff, &json!({ "a": "x.dcast", "b": "y.dcast", "at_b": "2s" })).unwrap();
        assert_eq!(a, ["diff", "--json", "x.dcast", "y.dcast", "--at-b", "2s"]);
    }
}
