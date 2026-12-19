//! CLI wiring for `diff`, `annotate` and `export --at` (frozen HTML). The logic lives in
//! `domcast-format` (`semdiff`, `annotate`, `freeze`); this file parses flags, reads and writes
//! files, and prints.

use crate::config::{parse_color_scheme, parse_duration_ms, parse_viewport};
use crate::error::CliError;
use crate::{check_output_path, read_archive, write_archive};
use clap::{Args, Subcommand};
use domcast_format::{
    Annotation, AnnotationTarget, ColorScheme, FreezeOpts, OpError, OpErrorKind,
    add_annotation, format_semantic_diff, freeze_html, list_annotations, remove_annotations,
    semantic_diff, truncate_changes,
};
use serde_json::json;
use std::path::{Path, PathBuf};

fn op_error(e: OpError, hint: &str) -> CliError {
    match e.kind {
        OpErrorKind::Invalid => CliError::bad_args(e.code, e.message, hint),
        OpErrorKind::NotFound => CliError::not_found(e.code, e.message, hint),
    }
}

fn print_json(v: &impl serde::Serialize) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

// ---------------------------------------------------------------------------
// diff
// ---------------------------------------------------------------------------

#[derive(Args)]
pub struct DiffArgs {
    /// Recording A (before)
    pub a: PathBuf,
    /// Recording B (after); may be the same file as A with different --at-a/--at-b
    pub b: PathBuf,
    /// Moment of A to compare (default: A's final state)
    #[arg(long)]
    pub at_a: Option<String>,
    /// Moment of B to compare (default: B's final state)
    #[arg(long)]
    pub at_b: Option<String>,
    /// Maximum DOM changes listed (summary counts stay complete)
    #[arg(long, default_value_t = 200)]
    pub max_changes: usize,
}

pub fn cmd_diff(args: DiffArgs, json_mode: bool) -> Result<(), CliError> {
    let a = read_archive(&args.a)?;
    let b = read_archive(&args.b)?;
    let at_a = args.at_a.as_deref().map(parse_duration_ms).transpose()?;
    let at_b = args.at_b.as_deref().map(parse_duration_ms).transpose()?;
    let mut diff = semantic_diff(&a.doc, at_a, &b.doc, at_b).map_err(|e| {
        op_error(e, "Pass --at-a/--at-b within each recording (see `domcast inspect <file>` for durations).")
    })?;
    truncate_changes(&mut diff, args.max_changes);
    if diff.truncated {
        eprintln!(
            "notice: listed the first {} DOM changes; raise --max-changes for more",
            args.max_changes
        );
    }
    if json_mode {
        print_json(&diff);
    } else {
        print!("{}", format_semantic_diff(&diff));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// annotate
// ---------------------------------------------------------------------------

#[derive(Args)]
pub struct AnnotateArgs {
    /// Input .dcast archive
    pub input: PathBuf,
    #[command(subcommand)]
    pub action: AnnotateAction,
}

#[derive(Args)]
pub struct WriteFlags {
    /// Output .dcast path
    #[arg(short, long)]
    pub out: Option<PathBuf>,
    /// Rewrite the input file
    #[arg(long)]
    pub in_place: bool,
    /// Report what would change without writing
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand)]
pub enum AnnotateAction {
    /// Add an annotation (data only; players expose it, never paint it)
    Add {
        /// Start time (e.g. 3.2s)
        #[arg(long)]
        at: String,
        /// Duration (e.g. 2s); omit for a point annotation
        #[arg(long)]
        dur: Option<String>,
        /// note | chapter | callout
        #[arg(long, default_value = "note")]
        kind: String,
        /// Annotation text
        #[arg(long)]
        text: String,
        /// Target node id at --at (e.g. n42)
        #[arg(long)]
        target: Option<String>,
        /// Target CSS selector
        #[arg(long)]
        selector: Option<String>,
        /// Explicit id (default: next free a<N>)
        #[arg(long)]
        id: Option<String>,
        /// Free-form JSON metadata
        #[arg(long)]
        meta: Option<String>,
        #[command(flatten)]
        write: WriteFlags,
    },
    /// List annotations
    List {
        /// Only this kind
        #[arg(long)]
        kind: Option<String>,
        /// Only annotations active in this range (e.g. 1s..5s)
        #[arg(long)]
        range: Option<String>,
    },
    /// Remove annotations by id
    Rm {
        /// Annotation ids
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        write: WriteFlags,
    },
}

pub fn cmd_annotate(args: AnnotateArgs, force: bool, json_mode: bool) -> Result<(), CliError> {
    let mut archive = read_archive(&args.input)?;
    match args.action {
        AnnotateAction::List { kind, range } => {
            let (from, to) = match range {
                Some(r) => crate::config::parse_range_ms(&r)?,
                None => (0, u64::MAX),
            };
            let list = list_annotations(&archive.doc, from, to, kind.as_deref());
            if json_mode {
                print_json(&json!({ "annotations": list }));
            } else if list.is_empty() {
                println!("no annotations");
            } else {
                for a in list {
                    println!("{}", format_annotation(a));
                }
            }
            Ok(())
        }
        AnnotateAction::Add { at, dur, kind, text, target, selector, id, meta, write } => {
            let out = output_path(&args.input, &write, force)?;
            let t = parse_duration_ms(&at)?;
            let dur = dur.as_deref().map(parse_duration_ms).transpose()?;
            let node = target
                .map(|s| {
                    s.trim().trim_start_matches(['n', 'N']).parse::<u32>().map_err(|_| {
                        CliError::bad_args("INVALID_NODE_ID", format!("Invalid --target node id '{s}'"), "Example: --target n42")
                    })
                })
                .transpose()?;
            let meta = meta
                .map(|m| {
                    serde_json::from_str(&m).map_err(|e| {
                        CliError::bad_args("INVALID_META", format!("--meta is not valid JSON: {e}"), "Example: --meta '{\"step\":2}'")
                    })
                })
                .transpose()?;
            let ann = Annotation {
                id: id.unwrap_or_default(),
                t,
                dur,
                kind,
                text,
                target: (node.is_some() || selector.is_some())
                    .then_some(AnnotationTarget { id: node, sel: selector, extra: Default::default() }),
                meta,
                extra: Default::default(),
            };
            let new_id = add_annotation(&mut archive.doc, ann).map_err(|e| {
                op_error(e, "Check --at/--dur against the recording, --kind (note|chapter|callout) and --target.")
                    .with_next([format!("domcast inspect {} --at {at}", args.input.display())])
            })?;
            let added = archive.doc.annotations.iter().find(|a| a.id == new_id).cloned();
            let bytes = finish_write(&archive, out.as_deref(), write.dry_run)?;
            if json_mode {
                print_json(&json!({ "ok": true, "dry_run": write.dry_run, "file": out.map(|p| p.display().to_string()), "bytes": bytes, "annotation": added }));
            } else if let Some(a) = added {
                println!("{}{}", if write.dry_run { "(dry run) " } else { "added " }, format_annotation(&a));
            }
            Ok(())
        }
        AnnotateAction::Rm { ids, write } => {
            let out = output_path(&args.input, &write, force)?;
            let removed = remove_annotations(&mut archive.doc, &ids).map_err(|e| {
                op_error(e, "List annotation ids first.")
                    .with_next([format!("domcast annotate {} list", args.input.display())])
            })?;
            let bytes = finish_write(&archive, out.as_deref(), write.dry_run)?;
            if json_mode {
                print_json(&json!({ "ok": true, "dry_run": write.dry_run, "file": out.map(|p| p.display().to_string()), "bytes": bytes, "removed": removed }));
            } else {
                for a in &removed {
                    println!("{}{}", if write.dry_run { "(dry run) would remove " } else { "removed " }, format_annotation(a));
                }
            }
            Ok(())
        }
    }
}

fn output_path(input: &Path, w: &WriteFlags, force: bool) -> Result<Option<PathBuf>, CliError> {
    match (&w.out, w.in_place) {
        (Some(_), true) => Err(CliError::bad_args(
            "CONFLICTING_OUTPUT",
            "Pass either -o or --in-place, not both",
            "Annotations are written to a new file (-o) or the input (--in-place).",
        )),
        (Some(p), false) => {
            if !w.dry_run {
                check_output_path(p, force, false)?;
            }
            Ok(Some(p.clone()))
        }
        (None, true) => Ok(Some(input.to_path_buf())),
        (None, false) if w.dry_run => Ok(None),
        (None, false) => Err(CliError::bad_args(
            "OUTPUT_REQUIRED",
            "annotate add/rm writes a new file: pass -o out.dcast or --in-place",
            "Example: domcast annotate demo.dcast add --at 2s --text \"Step 1\" --in-place",
        )),
    }
}

fn finish_write(
    archive: &domcast_format::DcastArchive,
    out: Option<&Path>,
    dry_run: bool,
) -> Result<Option<usize>, CliError> {
    match out {
        Some(p) if !dry_run => write_archive(p, archive).map(Some),
        _ => Ok(None),
    }
}

fn format_annotation(a: &Annotation) -> String {
    let dur = a.dur.map(|d| format!("+{:.2}s", d as f64 / 1000.0)).unwrap_or_default();
    let target = a
        .target
        .as_ref()
        .map(|t| match (t.id, &t.sel) {
            (Some(id), Some(sel)) => format!(" [n{id} {sel}]"),
            (Some(id), None) => format!(" [n{id}]"),
            (None, Some(sel)) => format!(" [{sel}]"),
            (None, None) => String::new(),
        })
        .unwrap_or_default();
    format!("{} @{:.2}s{dur} {}{target} \"{}\"", a.id, a.t as f64 / 1000.0, a.kind, a.text)
}

// ---------------------------------------------------------------------------
// export --at (frozen HTML) and the experimental viewport/theme retarget
// ---------------------------------------------------------------------------

/// Parsed `--viewport WxH` and `--theme light|dark`.
pub type RetargetFlags = (Option<(u32, u32)>, Option<ColorScheme>);

pub fn retarget_flags(viewport: Option<&str>, theme: Option<&str>) -> Result<RetargetFlags, CliError> {
    Ok((
        viewport.map(parse_viewport).transpose()?,
        theme.map(parse_color_scheme).transpose()?,
    ))
}

pub fn export_frozen(
    input: &Path,
    out: &Path,
    at: Option<&str>,
    viewport: Option<(u32, u32)>,
    color_scheme: Option<ColorScheme>,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    let archive = read_archive(input)?;
    let opts = FreezeOpts {
        at: at.map(parse_duration_ms).transpose()?,
        viewport,
        color_scheme,
    };
    let (html, report) = freeze_html(&archive.doc, &archive.assets, &opts).map_err(|e| {
        op_error(e, "Pass --at within the recording (see `domcast inspect <file>`).")
    })?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| CliError::bad_args("IO_ERROR", e.to_string(), ""))?;
    }
    std::fs::write(out, &html)
        .map_err(|e| CliError::bad_args("IO_ERROR", format!("Failed to write HTML: {e}"), ""))?;
    if json_mode {
        let mut v = serde_json::to_value(&report).unwrap_or_default();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("ok".into(), json!(true));
            obj.insert("format".into(), json!("html-frozen"));
            obj.insert("file".into(), json!(out.display().to_string()));
        }
        print_json(&v);
    } else if !quiet {
        println!(
            "froze {} @{:.2}s ({}x{} {:?}, {} assets inlined, {} bytes)",
            out.display(),
            report.t_ms as f64 / 1000.0,
            report.viewport[0],
            report.viewport[1],
            report.color_scheme,
            report.assets_inlined,
            report.bytes
        );
        for note in &report.approximations {
            eprintln!("note: {note}");
        }
    }
    Ok(())
}
