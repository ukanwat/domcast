//! Every `domcast <command> --flag` written in the repo's docs exists in the binary.
//!
//! Scans every Markdown/MDX/Astro file (README, the design docs, crate and package READMEs,
//! the skill and the site) for commands in code: fenced blocks (with `\` continuations) and
//! inline code spans, including spans that leave out the `domcast` prefix (`rec --viewport`).
//! The body of a fence after `$ domcast ... --help` is the binary's own output and is skipped.
//! The command must be one `domcast --help` lists, and each long flag must appear in that
//! command's `--help` or in one of its subcommands'. In `.astro` pages, where backticks are JS
//! template strings, every line is scanned and only known commands are checked (the rest is
//! prose like "domcast records"). A line can opt out with `doc-check: skip` (for history that
//! names a removed flag on purpose).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

fn help(args: &[&str]) -> Option<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_domcast"))
        .args(args)
        .arg("--help")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Names listed under `Commands:` (up to `Options:`/`Arguments:`), minus `help`.
fn subcommands(text: &str) -> Vec<String> {
    let Some(rest) = text.split("Commands:\n").nth(1) else {
        return vec![];
    };
    rest.lines()
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|n| *n != "help")
        .map(str::to_string)
        .collect()
}

fn long_flags(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| t.starts_with("--") && t.as_bytes().get(2).is_some_and(u8::is_ascii_lowercase))
        .map(|t| {
            t.trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_string()
        })
        .collect()
}

/// command -> every long flag it or its subcommands accept.
fn cli_flags() -> BTreeMap<String, BTreeSet<String>> {
    let top = help(&[]).expect("domcast --help");
    let mut map = BTreeMap::new();
    for cmd in subcommands(&top) {
        let text = help(&[&cmd]).unwrap_or_else(|| panic!("domcast {cmd} --help"));
        let mut flags = long_flags(&text);
        for sub in subcommands(&text) {
            // `annotate <INPUT> add`: subcommands that sit after a positional.
            let sub_text = help(&[&cmd, &sub])
                .or_else(|| help(&[&cmd, "FILE", &sub]))
                .unwrap_or_else(|| panic!("domcast {cmd} {sub} --help"));
            flags.extend(long_flags(&sub_text));
        }
        map.insert(cmd, flags);
    }
    map
}

fn doc_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                "node_modules" | "target" | "dist" | ".git" | ".astro" | ".worktrees"
            ) {
                doc_files(&path, out);
            }
        } else if name.ends_with(".md") || name.ends_with(".mdx") || name.ends_with(".astro") {
            out.push(path);
        }
    }
}

/// Code segments of a file, each with its 1-based line number.
fn code_segments(
    text: &str,
    commands: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<(usize, String)> {
    let mut segs = Vec::new();
    let mut fence = false;
    // Inside a fence after `$ domcast ... --help`: the binary's own output (gen-docs.py), not docs.
    let mut help_output = false;
    let mut pending: Option<(usize, String)> = None;
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.trim_start().starts_with("```") {
            fence = !fence;
            help_output = false;
            continue;
        }
        if help_output {
            continue;
        }
        if line.contains("doc-check: skip") {
            continue;
        }
        if fence {
            let (start, mut joined) = pending.take().unwrap_or((n, String::new()));
            joined.push(' ');
            match line.trim_end().strip_suffix('\\') {
                Some(head) => {
                    joined.push_str(head);
                    pending = Some((start, joined));
                }
                None => {
                    joined.push_str(line);
                    help_output = joined.trim_start().starts_with("$ domcast")
                        && joined.trim_end().ends_with("--help");
                    segs.push((start, joined));
                }
            }
            continue;
        }
        for (k, span) in line.split('`').enumerate() {
            if k % 2 == 0 {
                continue;
            }
            segs.push((n, span.to_string()));
            // `rec --viewport` in prose means `domcast rec --viewport`.
            let mut words = span.split_whitespace();
            if let (Some(cmd), Some(next)) = (words.next(), words.next())
                && commands.contains_key(cmd)
                && next.starts_with("--")
            {
                segs.push((n, format!("domcast {span}")));
            }
        }
    }
    segs
}

/// `(command, flags)` for each `domcast <command> ...` in a segment.
fn invocations(seg: &str) -> Vec<(String, Vec<String>)> {
    let mut found = Vec::new();
    let bytes = seg.as_bytes();
    let mut from = 0;
    while let Some(pos) = seg[from..].find("domcast") {
        let at = from + pos;
        from = at + "domcast".len();
        let before_ok = at == 0 || {
            let c = bytes[at - 1] as char;
            !(c.is_ascii_alphanumeric() || "/@.-_".contains(c))
        };
        let after = &seg[from..];
        if !before_ok || !after.starts_with([' ', '\t']) {
            continue;
        }
        let mut tokens = after.split_whitespace();
        let Some(cmd) = tokens.next() else { continue };
        if !cmd.starts_with(|c: char| c.is_ascii_lowercase())
            || !cmd.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        {
            continue;
        }
        let mut flags = Vec::new();
        for t in tokens {
            if matches!(t, "|" | "||" | "&&" | ";" | "--" | ">" | "2>&1")
                || t.starts_with('#')
                || t.starts_with("//")
            {
                break;
            }
            let t = t.trim_start_matches(['[', '(', '"', '\'']);
            if t.starts_with("--") && t.as_bytes().get(2).is_some_and(u8::is_ascii_lowercase) {
                let name: String = t
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                    .collect();
                flags.push(name);
            }
        }
        found.push((cmd.to_string(), flags));
    }
    found
}

#[test]
fn every_documented_flag_exists() {
    let commands = cli_flags();
    assert!(
        commands.contains_key("rec") && commands["rec"].contains("--viewport"),
        "help parsing broke: {commands:?}"
    );

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let mut files = Vec::new();
    doc_files(&root, &mut files);
    files.sort();

    let mut problems = Vec::new();
    let mut checked = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let rel = file.strip_prefix(&root).unwrap().display().to_string();
        let astro = rel.ends_with(".astro");
        let segments = if astro {
            let lines = text.lines().enumerate();
            lines.map(|(i, l)| (i + 1, l.to_string())).collect()
        } else {
            code_segments(&text, &commands)
        };
        for (line, seg) in segments {
            for (cmd, flags) in invocations(&seg) {
                let Some(known) = commands.get(&cmd) else {
                    if !astro {
                        checked += 1;
                        problems.push(format!("{rel}:{line}: `domcast {cmd}` is not a command"));
                    }
                    continue;
                };
                checked += 1;
                for flag in flags {
                    if !known.contains(&flag) {
                        problems.push(format!("{rel}:{line}: `domcast {cmd}` has no {flag}"));
                    }
                }
            }
        }
    }
    assert!(
        checked > 100,
        "only {checked} documented commands found; is the scan broken?"
    );
    assert!(
        problems.is_empty(),
        "{} documented flag(s) the CLI doesn't have:\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn the_scanner_reads_what_docs_write() {
    let mut commands = BTreeMap::new();
    commands.insert("rec".to_string(), BTreeSet::new());
    let help = "```text\n$ domcast mcp --help\nServe the domcast tools\n```\n";
    assert_eq!(code_segments(help, &BTreeMap::new()).len(), 1);
    let segs = code_segments(
        "Use `rec --size`.\n```sh\ndomcast patch a.dcast \\\n  --set x # c\n```\n",
        &commands,
    );
    let all: Vec<_> = segs
        .iter()
        .flat_map(|(n, s)| invocations(s).into_iter().map(move |i| (*n, i)))
        .collect();
    assert_eq!(
        all,
        vec![
            (1, ("rec".to_string(), vec!["--size".to_string()])),
            (3, ("patch".to_string(), vec!["--set".to_string()])),
        ]
    );
    assert!(
        invocations(
            "cargo install domcast --locked; @domcast/player; claude mcp add domcast -- domcast mcp"
        )
        .iter()
        .all(|(c, _)| c == "mcp")
    );
}
