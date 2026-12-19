//! `domcast mcp`: a stdio MCP server (newline-delimited JSON-RPC 2.0).
//!
//! Every tool runs this same binary with the matching subcommand and `--json`, so a tool result
//! is byte-for-byte the CLI's `--json` output (success envelope or self-correcting error).
//!
//! The caller is a model that the page it records can prompt-inject, so arguments are data,
//! never flags: positionals follow `--`, positional and path values may not start with `-`, and
//! file paths are confined to the workspace root (`DOMCAST_MCP_ROOT`, else the server's working
//! directory): no `..`, nothing outside it, no symlink out of it.

use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Clone, Copy)]
enum Arg {
    /// Positional argument.
    Pos,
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
                if matches!(arg, Arg::Many(_)) {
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

/// Tool parameters that are file paths (confined to the workspace root).
const PATH_PARAMS: &[&str] = &["file", "out", "wrapper"];

/// The directory tool paths are confined to.
fn workspace_root() -> Result<PathBuf, String> {
    let root = match std::env::var_os("DOMCAST_MCP_ROOT") {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    root.canonicalize().map_err(|e| format!("workspace root {}: {e}", root.display()))
}

/// `raw` as a path inside `root`, or why not.
fn confine(name: &str, raw: &str, root: &Path) -> Result<String, String> {
    let p = Path::new(raw);
    if p.components().any(|c| c == Component::ParentDir) {
        return Err(format!("argument '{name}' may not contain '..'"));
    }
    let full = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
    // The longest existing ancestor, with symlinks resolved, must be inside the root.
    let mut existing = full.as_path();
    while !existing.exists() {
        existing = existing.parent().ok_or_else(|| format!("argument '{name}' is not a usable path"))?;
    }
    let real = existing.canonicalize().map_err(|e| format!("argument '{name}': {e}"))?;
    if !real.starts_with(root) {
        return Err(format!("argument '{name}' must be inside the workspace {}", root.display()));
    }
    Ok(full.to_string_lossy().into_owned())
}

/// Builds the CLI argv for a tool call, or an argument error message.
fn argv(tool: &Tool, args: &Value) -> Result<Vec<String>, String> {
    argv_in(tool, args, &workspace_root()?)
}

fn argv_in(tool: &Tool, args: &Value, root: &Path) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = tool.subcommand.iter().map(|s| s.to_string()).collect();
    out.push("--json".into());
    let mut positionals = Vec::new();
    for (name, _, _, arg, required) in tool.params {
        let Some(v) = args.get(*name).filter(|v| !v.is_null()) else {
            if *required {
                return Err(format!("missing required argument '{name}'"));
            }
            continue;
        };
        let bad = || format!("argument '{name}' has the wrong type");
        let value = |v: &Value| -> Result<String, String> {
            let s = scalar(v).ok_or_else(bad)?;
            let is_path = PATH_PARAMS.contains(name);
            if (is_path || matches!(arg, Arg::Pos)) && s.trim_start().starts_with('-') {
                return Err(format!("argument '{name}' may not start with '-'"));
            }
            if is_path { confine(name, &s, root) } else { Ok(s) }
        };
        match arg {
            Arg::Pos => positionals.push(value(v)?),
            Arg::Opt(flag) => {
                out.push((*flag).into());
                out.push(value(v)?);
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
    // Positionals are data: after `--` nothing is parsed as a flag.
    if !positionals.is_empty() {
        out.push("--".into());
        out.extend(positionals);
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
    let root = workspace_root().map_err(|e| (-32603, e))?;
    let out = Command::new(exe)
        .current_dir(&root)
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

    fn tool(name: &str) -> &'static Tool {
        TOOLS.iter().find(|t| t.name == name).unwrap()
    }

    #[test]
    fn maps_tool_arguments_to_cli_flags() {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let p = |f: &str| root.join(f).to_string_lossy().into_owned();
        let a = argv_in(tool("patch"), &json!({ "file": "a.dcast", "out": "b.dcast", "redact": [".email", "#key"], "dry_run": true, "force": false }), &root).unwrap();
        assert_eq!(a, ["patch", "--json", "--out", &p("b.dcast"), "--redact", ".email", "--redact", "#key", "--dry-run", "--", &p("a.dcast")]);
        let a = argv_in(tool("record_mark"), &json!({ "name": "s1", "data": { "k": 1 } }), &root).unwrap();
        assert_eq!(a, ["mark", "--json", "--data", r#"{"k":1}"#, "--", "s1"]);
        assert!(argv_in(tool("record_mark"), &json!({}), &root).is_err());
    }

    /// M16: tool arguments can never become flags or reach outside the workspace.
    #[test]
    fn tool_arguments_are_data_and_paths_stay_in_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let err = |t: &str, a: Value| argv_in(tool(t), &a, &root).unwrap_err();
        assert!(err("inspect", json!({ "file": "--help" })).contains("may not start with '-'"));
        assert!(err("record_start", json!({ "url": "--cdp=ws://attacker:9222" })).contains("may not start with '-'"));
        assert!(err("record_mark", json!({ "name": "-x" })).contains("may not start with '-'"));
        assert!(err("export", json!({ "file": "a.dcast", "out": "../escape.html" })).contains(".."));
        assert!(err("export", json!({ "file": "a.dcast", "out": "/etc/passwd" })).contains("inside the workspace"));
        assert!(err("export", json!({ "file": "a.dcast", "out": "x.mp4", "wrapper": "/etc/hosts" })).contains("inside the workspace"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/tmp", root.join("link")).unwrap();
            assert!(err("export", json!({ "file": "a.dcast", "out": "link/x.html" })).contains("inside the workspace"));
        }
        let ok = argv_in(tool("export"), &json!({ "file": "rec/a.dcast", "out": "out/a.html" }), &root).unwrap();
        assert_eq!(ok.last().unwrap(), &root.join("rec/a.dcast").to_string_lossy().into_owned());
        assert_eq!(ok[ok.len() - 2], "--");
    }
}
