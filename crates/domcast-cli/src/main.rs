mod assets;
#[cfg(feature = "audio")]
mod audio;
mod config;
mod error;
mod export;
mod mcp;
mod play;
mod primitives;
mod stream;
mod wrapper;
#[cfg(feature = "stream")]
mod live;
mod session;

use assets::{SKILL_MD, SKILL_REFERENCES, player_with_media};
use clap::{Args, Parser, Subcommand};
use config::{
    CliConfig, SpeedSpec, is_json_mode, parse_color_scheme, parse_duration_ms, parse_range_ms, time_within_recording,
    within_recording,
    parse_speed_spec, parse_viewport, require_experimental,
};
use domcast_cdp::{
    CdpRecorder, GuideOpts, RecordOpts, RenderOpts, VideoFormat, export_markdown_guide,
    render_video, verify_in_browser,
};
use domcast_format::{
    AudioKind, DcastArchive, EventPayload, FLAG_HAS_AUDIO, InspectAtOpts, VerifyReport,
    filter_summary_fields, format_diff, format_summary, generate_playwright_test, inspect_at,
    inspect_diff, inspect_summary, search_timeline, verify_archive, verify_invariants,
};
use domcast_opt::{
    AudioAddition, EditOpts, OptimizeOpts, PatchOp, PatchOpts, PatchSpec, compress_idle_opts,
    concat, edit, optimize_no_bigger, patch, pattern_matches, verify_no_pii, verify_patterns,
};
use error::{CliError, EXIT_OK};
use export::{HtmlBundleOpts, build_standalone_html};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "domcast",
    version = env!("CARGO_PKG_VERSION"),
    about = "Open, self-contained, script-free DOM recording toolchain (.dcast v1)"
)]
struct Cli {
    /// Emit machine-readable JSON only to stdout
    #[arg(long, global = true)]
    json: bool,

    /// Suppress non-error progress output on stderr
    #[arg(long, short, global = true)]
    quiet: bool,

    /// Enable verbose diagnostic logging on stderr
    #[arg(long, short, global = true)]
    verbose: bool,

    /// Allow overwriting existing output files
    #[arg(long, short, global = true)]
    force: bool,

    /// Explicit path to domcast TOML config file
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Record a browser session (live Chrome, existing --cdp, or wrapped command) to .dcast
    Rec(RecArgs),
    /// Start a non-blocking background recording session (agent-native triad)
    Start(StartArgs),
    /// Inject a named chapter/step marker into a running recording session
    Mark(MarkArgs),
    /// Stop a background recording session and finalize the .dcast file
    Stop(StopArgs),
    /// Optimize a .dcast archive (dedup, WebP, font subsetting, keyframes); never makes it bigger
    Opt(OptArgs),
    /// Rewrite or permanently redact DOM nodes, attributes, inputs, and traces
    Patch(PatchArgs),
    /// Non-destructive timeline surgery (trim, cut, compress idle, speed, audio)
    Edit(EditArgs),
    /// Concatenate multiple .dcast recordings into one seamless timeline
    Concat(ConcatArgs),
    /// Recover the .dcast of an interrupted recording from its journal (`<out>.dcast.journal`)
    Repair(RepairArgs),
    /// Token-safe 3-level recording inspection, diff, search, and Playwright export
    Inspect(InspectArgs),
    /// Semantic diff between two recordings (or two moments): elements, text, assets, styles
    Diff(primitives::DiffArgs),
    /// Add, list, or remove data-only annotations (note | chapter | callout)
    Annotate(primitives::AnnotateArgs),
    /// Export .dcast to standalone .html, .mp4, .webm, .gif, or Markdown SOP (.md)
    Export(ExportArgs),
    /// Open recordings in a native window (OS webview), or with --browser in a local preview server
    Play(PlayArgs),
    /// [experimental] Drive a headless browser from a normal tab: live stream + viewer page with a URL bar
    ///
    /// Not part of the v1 feature set: needs `--experimental` or DOMCAST_EXPERIMENTAL=1.
    ///
    /// Video and canvas play as real-time tracks at the link's rate. Sound needs a PulseAudio
    /// server for the user (or PipeWire's pulse server) with `pactl` and `parec` (Debian/Ubuntu:
    /// `apt install pulseaudio pulseaudio-utils`, then `pulseaudio --start --exit-idle-time=-1`);
    /// without one the session runs silent and says so.
    #[cfg(feature = "stream")]
    #[command(display_order = 900)]
    Live(LiveCmdArgs),
    /// Verify structural invariants, sanitization, and optional live headless Chrome replay
    Verify(VerifyArgs),
    /// Install or print the embedded domcast agent skill (SKILL.md + references/)
    Skill(SkillArgs),
    /// Serve the domcast tools over MCP on stdio (record_start/mark/stop, inspect, diff, annotate, search, patch, export)
    Mcp,
    /// Internal detached daemon subprocess for `start`/`mark`/`stop`
    #[command(name = "__daemon", hide = true)]
    Daemon(DaemonArgs),
}

#[derive(Args)]
struct RecArgs {
    /// URL and/or output .dcast path (accepts `[url]`, `[out.dcast]`, or `[out.dcast] [url]`)
    pos: Vec<String>,
    /// Output .dcast path
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Attach to existing Chrome/BrowserOS/Playwright CDP endpoint (port, http://, or ws://)
    #[arg(long)]
    cdp: Option<String>,
    /// Page to record on --cdp: target id or URL/title substring (default: active/first page)
    #[arg(long)]
    target: Option<String>,
    /// Viewport size WxH (default 1280x800)
    #[arg(long, alias = "size")]
    viewport: Option<String>,
    /// Device pixel ratio
    #[arg(long)]
    dpr: Option<f64>,
    /// Emulated color scheme: light or dark
    #[arg(long)]
    color_scheme: Option<String>,
    /// Enable console & network trace capture (auth/cookie headers stripped)
    #[arg(long)]
    trace: bool,
    /// Optional audio file to attach after recording
    #[arg(long)]
    audio: Option<PathBuf>,
    /// Run optimization pass automatically after stopping
    #[arg(long)]
    opt: bool,
    /// Maximum recording duration (e.g. 10s, 1m)
    #[arg(long)]
    duration: Option<String>,
    /// Show visible browser window instead of headless
    #[arg(long)]
    headed: bool,
    /// [experimental: needs --experimental] Stream live over WebSocket ([addr:]port; default 127.0.0.1:4174, or 0.0.0.0:4174 with
    /// --token). Without -o no file is written; with -o the same recording is also saved
    /// (streaming never changes what is recorded)
    #[arg(long, value_name = "ADDR", num_args = 0..=1, default_missing_value = "")]
    stream: Option<String>,
    /// Turn on live streaming, which is experimental and not part of the v1 feature set
    /// (or set DOMCAST_EXPERIMENTAL=1)
    #[arg(long)]
    experimental: bool,
    /// Viewer token for --stream (default: a random one, printed in the viewer URL). Every
    /// viewer needs it
    #[arg(long, requires = "stream")]
    token: Option<String>,
    /// Token for the control scope of --stream (takeover), different from the viewer token;
    /// without it takeover is off
    #[arg(long, requires = "stream")]
    control_token: Option<String>,
    /// A browser origin (scheme://host[:port]) whose pages may connect to --stream, besides
    /// pages on the stream's own host (repeatable)
    #[arg(long, value_name = "ORIGIN", requires = "stream")]
    allow_origin: Vec<String>,
    /// Redaction rules (patches.json, same format as `patch --spec`) applied before frames
    /// leave the machine and to the file
    #[arg(long, value_name = "RULES_JSON")]
    redact: Option<PathBuf>,
    /// Record Chrome's error page when the page fails to load (default: fail with exit 5)
    #[arg(long)]
    allow_error_pages: bool,
    /// Don't pack the platform (system) fonts the page's text used: replays then lay text out
    /// with the viewer's own fonts for names like Verdana or system-ui (SCHEMA.md §3.3)
    #[arg(long)]
    no_platform_fonts: bool,
    /// Allow a page URL that is not http(s) (file://, data:, chrome://, ...): its content (e.g.
    /// a local file) goes into a shareable recording, so it is refused by default
    #[arg(long)]
    allow_any_scheme: bool,
    /// Optional command to run while recording (stops automatically when command exits)
    #[arg(last = true, allow_hyphen_values = true)]
    cmd: Vec<String>,
}

#[derive(Args)]
struct StartArgs {
    /// Target URL and/or output hint
    pos: Vec<String>,
    /// Attach to existing CDP endpoint
    #[arg(long)]
    cdp: Option<String>,
    /// Page to record on --cdp: target id or URL/title substring (default: active/first page)
    #[arg(long)]
    target: Option<String>,
    /// Explicit session ID (auto-assigned if omitted)
    #[arg(long)]
    session: Option<String>,
    /// Viewport size WxH
    #[arg(long, alias = "size")]
    viewport: Option<String>,
    /// Device pixel ratio
    #[arg(long)]
    dpr: Option<f64>,
    /// Emulated color scheme: light or dark
    #[arg(long)]
    color_scheme: Option<String>,
    /// Enable console & network trace capture
    #[arg(long)]
    trace: bool,
    /// Allow a page URL that is not http(s) (file://, data:, chrome://, ...): its content (e.g.
    /// a local file) goes into a shareable recording, so it is refused by default
    #[arg(long)]
    allow_any_scheme: bool,
}

#[derive(Args)]
struct MarkArgs {
    /// Marker name (slug)
    name: String,
    /// Human-readable step label
    #[arg(long)]
    label: Option<String>,
    /// Optional CSS selector associated with the step
    #[arg(long)]
    selector: Option<String>,
    /// Optional JSON metadata payload
    #[arg(long)]
    data: Option<String>,
    /// Target session ID
    #[arg(long)]
    session: Option<String>,
}

#[derive(Args)]
struct StopArgs {
    /// Output .dcast path
    #[arg(short, long, default_value = "recording.dcast")]
    out: PathBuf,
    /// Target session ID
    #[arg(long)]
    session: Option<String>,
    /// Optimize recording after finalizing
    #[arg(long)]
    opt: bool,
    /// Verify invariants (+ headless browser replay if available) after saving
    #[arg(long)]
    verify: bool,
}

#[derive(Args)]
struct OptArgs {
    /// Input .dcast archive
    input: PathBuf,
    /// Output .dcast path
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Modify the input file in place
    #[arg(long)]
    in_place: bool,
    /// Skip Unicode font subsetting
    #[arg(long, alias = "no-subset-fonts")]
    no_fonts: bool,
    /// Skip PNG/JPEG to WebP transcoding
    #[arg(long)]
    no_webp: bool,
    /// WebP quality hint (0..=100)
    #[arg(long)]
    webp_quality: Option<u8>,
    /// Periodic keyframe interval (e.g. 5s; 0 disables)
    #[arg(long)]
    keyframe_every: Option<String>,
    /// Strip original source URLs (`origUrl`) from asset table
    #[arg(long)]
    strip_provenance: bool,
    /// Preview optimization stats without writing output
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct PatchArgs {
    /// Input .dcast archive
    input: PathBuf,
    /// Output .dcast path
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Modify the input file in place
    #[arg(long)]
    in_place: bool,
    /// Redact matching CSS selector(s)
    #[arg(long)]
    redact: Vec<String>,
    /// Redact regex pattern matches across DOM/inputs/traces
    #[arg(long)]
    redact_regex: Vec<String>,
    /// Redact matching CSS selector(s) and blur them (a blur filter in their inline style)
    #[arg(long)]
    blur: Vec<String>,
    /// Remove matching CSS selector(s)
    #[arg(long)]
    remove: Vec<String>,
    /// Replace text inside selector (`selector=value`)
    #[arg(long)]
    set_text: Vec<String>,
    /// Set attribute on selector (`selector@attr=value`)
    #[arg(long, alias = "set")]
    set_attr: Vec<String>,
    /// Global replacement (`match=replacement`, supports `re:/pattern/[i]=replacement`)
    #[arg(long)]
    replace: Vec<String>,
    /// Restrict patch ops to timestamp range (`start..end`)
    #[arg(long)]
    range: Option<String>,
    /// Restrict patch ops from start timestamp
    #[arg(long)]
    from: Option<String>,
    /// Restrict patch ops until end timestamp
    #[arg(long)]
    to: Option<String>,
    /// Declarative patches.json spec file
    #[arg(long)]
    spec: Option<PathBuf>,
    /// Fail with exit code 6 if residual email/JWT/API key/card patterns remain
    #[arg(long)]
    verify_no_pii: bool,
    /// Compute match counts without writing output
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct EditArgs {
    /// Input .dcast archive
    input: PathBuf,
    /// Output .dcast path
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Modify the input file in place
    #[arg(long)]
    in_place: bool,
    /// Keep only time window `start..end`
    #[arg(long)]
    trim: Option<String>,
    /// Remove time window `start..end` (repeatable)
    #[arg(long)]
    cut: Vec<String>,
    /// Compress idle pauses longer than duration (e.g. 1.5s)
    #[arg(long)]
    compress_idle: Option<String>,
    /// Speed multiplier (`1.25x` or `8.0s..11.0s=2.5x`, repeatable)
    #[arg(long)]
    speed: Vec<String>,
    /// Attach an audio file
    #[arg(long)]
    audio: Option<PathBuf>,
    /// Start offset for attached audio track (e.g. 1.0s)
    #[arg(long)]
    audio_offset: Option<String>,
    /// Strip all audio tracks
    #[arg(long)]
    mute: bool,
    /// Preview edited duration without writing output
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct ConcatArgs {
    /// Input .dcast archives in playback order
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Output merged .dcast path
    #[arg(short, long)]
    out: PathBuf,
}

#[derive(Args)]
struct RepairArgs {
    /// The journal a killed `rec` left (`<out>.dcast.journal`)
    input: PathBuf,
    /// Output .dcast path (default: the journal's path without `.journal`)
    #[arg(short, long)]
    out: Option<PathBuf>,
}

#[derive(Args)]
struct InspectArgs {
    /// Input .dcast archive
    input: PathBuf,
    /// Filter summary JSON fields (comma-separated: meta,pages,clicks,errors,network,markers,stats)
    #[arg(long)]
    fields: Option<String>,
    /// Inspect DOM snapshot at timestamp (e.g. 4.2s)
    #[arg(long)]
    at: Option<String>,
    /// Narrow --at snapshot to CSS selector
    #[arg(long)]
    selector: Option<String>,
    /// Narrow --at snapshot around node ID (e.g. n42 or 42)
    #[arg(long)]
    around: Option<String>,
    /// Include bounding box info hint in --at inspection
    #[arg(long)]
    boxes: bool,
    /// Include style summary in --at inspection
    #[arg(long)]
    styles: bool,
    /// Max tree depth for --at inspection
    #[arg(long, default_value_t = 6)]
    depth: usize,
    /// Max output characters for --at inspection
    #[arg(long, default_value_t = 8000)]
    max_chars: usize,
    /// Output raw HTML instead of semantic tree for --at
    #[arg(long)]
    raw_html: bool,
    /// Semantic diff between two timestamps (`t1..t2`)
    #[arg(long)]
    diff: Option<String>,
    /// Search text across the entire timeline
    #[arg(long)]
    search: Option<String>,
    /// Show asset table size audit
    #[arg(long)]
    assets: bool,
    /// Show recorded console log events
    #[arg(long)]
    console: bool,
    /// Show recorded network trace events
    #[arg(long)]
    network: bool,
    /// Generate a runnable Playwright test reproducing the recording
    #[arg(long)]
    to_playwright: bool,
    /// Optional output path for --to-playwright
    #[arg(short, long)]
    out: Option<PathBuf>,
}

#[derive(Args)]
struct ExportArgs {
    /// Input .dcast archive
    input: PathBuf,
    /// Output path (.html, .mp4, .webm, .gif, .md)
    #[arg(short, long)]
    out: PathBuf,
    /// Explicit output format override (html|mp4|webm|gif|md|guide)
    #[arg(long)]
    to: Option<String>,
    /// Custom wrapper HTML scene (supports window.__domcastRender(ms))
    #[arg(long, alias = "template")]
    wrapper: Option<PathBuf>,
    /// Frames per second for video/GIF export
    #[arg(long, default_value_t = 30)]
    fps: u32,
    /// Output dimensions WxH (e.g. 1280x720)
    #[arg(long)]
    size: Option<String>,
    /// Device pixel ratio / scale factor
    #[arg(long, alias = "scale")]
    dpr: Option<f64>,
    /// Enable text selection/copy mode in exported HTML player
    #[arg(long)]
    copy_mode: bool,
    /// Hide the playback controls in the exported HTML player (shown by default)
    #[arg(long)]
    no_controls: bool,
    /// Turn off timeline search in the exported HTML player (on by default)
    #[arg(long)]
    no_search: bool,
    /// Autoplay in exported HTML player
    #[arg(long)]
    autoplay: bool,
    /// Loop playback in exported HTML player
    #[arg(long)]
    r#loop: bool,
    /// Custom title for exported HTML bundle
    #[arg(long)]
    title: Option<String>,
    /// Padding (px) around target elements in Markdown guide crops
    #[arg(long, default_value_t = 48)]
    crop_pad: u32,
    /// Freeze this moment (e.g. 3.2s) as a static, script-free HTML page instead of a player
    #[arg(long)]
    at: Option<String>,
    /// Experimental: lay the page out at another viewport (WxH) (html only)
    #[arg(long)]
    viewport: Option<String>,
    /// Experimental: replay with another color scheme, light|dark (html only)
    #[arg(long)]
    theme: Option<String>,
}

#[cfg(feature = "stream")]
#[derive(Args)]
struct LiveCmdArgs {
    /// Start URL (default https://example.com)
    url: Option<String>,
    /// Turn on live streaming, which is experimental and not part of the v1 feature set
    /// (or set DOMCAST_EXPERIMENTAL=1)
    #[arg(long)]
    experimental: bool,
    /// Stream port; the viewer page is served on the next port
    #[arg(long, default_value_t = 8787)]
    port: u16,
    /// Interface to bind (127.0.0.1; use 0.0.0.0 only behind a proxy such as a sandbox preview)
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// Exit when no viewer has been connected for this long
    #[arg(long, default_value = "10m")]
    idle_exit: String,
    /// Exit after this long regardless
    #[arg(long, default_value = "120m")]
    deadline: String,
    /// Show the browser window
    #[arg(long)]
    headed: bool,
    /// Don't pack the platform (system) fonts the page's text used: replays then lay text out
    /// with the viewer's own fonts for names like Verdana or system-ui (SCHEMA.md §3.3)
    #[arg(long)]
    no_platform_fonts: bool,
    /// A browser origin (scheme://host[:port]) whose pages may connect to the stream, besides
    /// pages on the stream's own host, e.g. a sandbox preview URL of the viewer page (repeatable)
    #[arg(long, value_name = "ORIGIN")]
    allow_origin: Vec<String>,
}

#[derive(Args)]
struct PlayArgs {
    /// .dcast recordings, one window each (none: an empty window that accepts drag-and-drop), or
    /// one live stream URL (ws://host:port/?t=TOKEN; experimental, needs --experimental), which is
    /// shown in the browser
    files: Vec<PathBuf>,
    /// Turn on live streaming, which is experimental and not part of the v1 feature set
    /// (or set DOMCAST_EXPERIMENTAL=1)
    #[arg(long)]
    experimental: bool,
    /// Seek here (milliseconds) before the first frame
    #[arg(long)]
    start: Option<u64>,
    /// Start playing immediately
    #[arg(long)]
    autoplay: bool,
    /// Loop playback
    #[arg(long = "loop")]
    loop_playback: bool,
    /// Start paused with selectable, copyable text
    #[arg(long)]
    copy: bool,
    /// Window title (default: the recording's title)
    #[arg(long)]
    title: Option<String>,
    /// Window inner size WxH in logical px (default: the recording's viewport)
    #[arg(long, value_parser = parse_size)]
    size: Option<(u32, u32)>,
    /// Serve one recording to the browser with live reload instead of opening a window
    /// (the only mode in builds without the `viewer` feature)
    #[arg(long)]
    browser: bool,
    /// Local port (0 for ephemeral) (--browser)
    #[arg(long, default_value_t = 4173, requires = "browser")]
    port: u16,
    /// Open the browser automatically (--browser)
    #[arg(long, requires = "browser")]
    open: bool,
    /// Watch .dcast and wrapper files for live reload via SSE (--browser)
    #[arg(long, requires = "browser")]
    watch: bool,
    /// Optional custom wrapper HTML file (--browser)
    #[arg(long, requires = "browser")]
    wrapper: Option<PathBuf>,
}

impl PlayArgs {
    /// One live stream URL: shown in the browser (the native viewer plays files).
    fn is_live(&self) -> bool {
        matches!(&self.files[..], [f] if f.to_str().is_some_and(|s| s.starts_with("ws://") || s.starts_with("wss://")))
    }
}

fn parse_size(v: &str) -> Result<(u32, u32), String> {
    let bad = || format!("'{v}' is not WxH");
    let (w, h) = v.split_once('x').ok_or_else(bad)?;
    Ok((w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?))
}

#[derive(Args)]
struct VerifyArgs {
    /// Input .dcast archive
    #[arg(required_unless_present = "live")]
    input: Option<PathBuf>,
    /// Also replay in headless Chrome to check images, fonts, console/CSP errors, and seek latency
    #[arg(long)]
    browser: bool,
    /// With --browser: replay with this player bundle (the one you ship) instead of the built-in
    /// one; a `media.min.js` next to it is served too, as a site would
    #[arg(long, value_name = "PLAYER_JS", requires = "browser")]
    player: Option<PathBuf>,
    /// Record URL (or the attached --cdp tab when URL is omitted) for --duration and check that
    /// replaying the recording reproduces the page's final DOM (node count, structure, text)
    #[arg(long, value_name = "URL", num_args = 0..=1, default_missing_value = "")]
    live: Option<String>,
    /// Recording length for --live
    #[arg(long, default_value = "3s")]
    duration: String,
    /// Existing browser for --live
    #[arg(long)]
    cdp: Option<String>,
    /// Tab on --cdp for --live: target id or URL/title substring
    #[arg(long)]
    target: Option<String>,
}

#[derive(Args)]
struct SkillArgs {
    #[command(subcommand)]
    action: SkillAction,
}

#[derive(Subcommand)]
enum SkillAction {
    /// Install SKILL.md and references/ into agent skill directories
    Install {
        /// Target agent(s): claude, codex, cursor, agy, or all
        #[arg(long, alias = "target", default_value = "all")]
        agent: String,
        /// Custom install directory override
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Print embedded SKILL.md to stdout
    Show,
}

#[derive(Args)]
struct DaemonArgs {
    #[arg(long)]
    session: String,
    #[arg(long)]
    url: Option<String>,
    #[arg(long)]
    cdp: Option<String>,
    #[arg(long)]
    target: Option<String>,
    #[arg(long)]
    no_emulate: bool,
    #[arg(long, default_value = "1280x800")]
    viewport: String,
    #[arg(long, default_value_t = 1.0)]
    dpr: f64,
    #[arg(long, default_value = "light")]
    color_scheme: String,
    #[arg(long)]
    trace: bool,
}

/// Stack for the runtime's threads: recording, diffing and replaying walk the DOM tree, and real
/// pages nest 1000+ levels deep. Reserved, not committed, memory.
const STACK_BYTES: usize = 512 * 1024 * 1024;

fn main() {
    // macOS may append a process serial number when it launches the binary from Finder.
    let cli = Cli::parse_from(std::env::args_os().filter(|a| !a.to_string_lossy().starts_with("-psn_")));
    // The native viewer owns the main thread (AppKit) and runs without the tokio runtime.
    #[cfg(feature = "viewer")]
    let cli = match cli {
        Cli { command: Commands::Play(args), json, .. } if !args.browser && !args.is_live() => {
            if let Err(e) = play_native(args) {
                e.print(json);
                std::process::exit(e.exit_code);
            }
            std::process::exit(EXIT_OK);
        }
        cli => cli,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(STACK_BYTES)
        .build()
        .expect("tokio runtime");
    // The entry future runs on a worker thread so it gets the large stack too.
    let code = runtime.block_on(async { tokio::spawn(entry(cli)).await.unwrap_or(1) });
    std::process::exit(code);
}

/// `domcast play` in a native window: `domcast_viewer::run` (one window per file).
#[cfg(feature = "viewer")]
fn play_native(args: PlayArgs) -> Result<(), CliError> {
    let opts = domcast_viewer::ViewerOptions {
        title: args.title,
        size: args.size,
        start_ms: args.start.unwrap_or(0),
        autoplay: args.autoplay,
        loop_playback: args.loop_playback,
        copy_mode: args.copy,
        ..Default::default()
    };
    domcast_viewer::run(args.files, opts).map_err(|e| {
        let mut err = match &e {
            domcast_viewer::ViewerError::Io { .. } => {
                CliError::not_found("FILE_NOT_FOUND", e.to_string(), "Check the file path.")
            }
            domcast_viewer::ViewerError::InvalidFile { .. } => {
                CliError::bad_args("INVALID_DCAST", e.to_string(), "Open a .dcast v1 recording.")
            }
            _ => CliError::browser(
                "VIEWER_FAILED",
                e.to_string(),
                "Retry with `domcast play --browser <file>` to use the browser instead.",
            ),
        };
        err.exit_code = e.exit_code();
        err
    })
}

async fn entry(cli: Cli) -> i32 {
    let cfg = match CliConfig::load(cli.config.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            e.print(cli.json);
            std::process::exit(e.exit_code);
        }
    };
    let json_mode = is_json_mode(cli.json, &cfg);

    let result = run(cli, cfg, json_mode).await;
    match result {
        Ok(()) => std::process::exit(EXIT_OK),
        Err(e) => {
            e.print(json_mode);
            std::process::exit(e.exit_code);
        }
    }
}

async fn run(cli: Cli, cfg: CliConfig, json_mode: bool) -> Result<(), CliError> {
    let force = cli.force;
    let quiet = cli.quiet;

    match cli.command {
        Commands::Rec(args) => cmd_rec(args, &cfg, force, quiet, json_mode).await,
        Commands::Start(args) => cmd_start(args, &cfg, json_mode).await,
        Commands::Mark(args) => cmd_mark(args, json_mode).await,
        Commands::Stop(args) => cmd_stop(args, force, json_mode).await,
        Commands::Opt(args) => cmd_opt(args, &cfg, force, quiet, json_mode),
        Commands::Patch(args) => cmd_patch(args, force, quiet, json_mode),
        Commands::Edit(args) => cmd_edit(args, force, quiet, json_mode),
        Commands::Concat(args) => cmd_concat(args, force, json_mode),
        Commands::Repair(args) => cmd_repair(args, force, json_mode),
        Commands::Inspect(args) => cmd_inspect(args, json_mode).await,
        Commands::Diff(args) => primitives::cmd_diff(args, json_mode),
        Commands::Annotate(args) => primitives::cmd_annotate(args, force, json_mode),
        Commands::Export(args) => cmd_export(args, force, quiet, json_mode).await,
        Commands::Play(args) => cmd_play(args).await,
        #[cfg(feature = "stream")]
        Commands::Live(a) => {
            require_experimental("`domcast live`", a.experimental)?;
            live::run(live::LiveArgs {
                url: a.url,
                host: a.host,
                port: a.port,
                idle_exit: Duration::from_millis(parse_duration_ms(&a.idle_exit)?),
                deadline: Duration::from_millis(parse_duration_ms(&a.deadline)?),
                headed: a.headed,
                platform_fonts: !a.no_platform_fonts,
                allow_origins: a.allow_origin,
            })
            .await
        }
        Commands::Verify(args) => cmd_verify(args, json_mode).await,
        Commands::Skill(args) => cmd_skill(args, json_mode),
        Commands::Mcp => {
            mcp::serve();
            Ok(())
        }
        Commands::Daemon(args) => {
            let (w, h) = parse_viewport(&args.viewport)?;
            let scheme = parse_color_scheme(&args.color_scheme)?;
            session::run_daemon(
                args.session,
                RecordOpts {
                    url: args.url,
                    cdp_endpoint: args.cdp,
                    target: args.target,
                    emulate: !args.no_emulate,
                    viewport_w: w,
                    viewport_h: h,
                    dpr: args.dpr,
                    color_scheme: scheme,
                    trace: args.trace,
                    headless: true,
                    ..Default::default()
                },
            )
            .await
        }
    }
}

fn resolve_url_and_out(
    pos: &[String],
    out_flag: Option<PathBuf>,
    default_out: &str,
) -> (Option<String>, PathBuf) {
    let mut url: Option<String> = None;
    let mut out: Option<PathBuf> = out_flag;

    match pos.len() {
        0 => {}
        1 => {
            let a = &pos[0];
            if a.ends_with(".dcast") && out.is_none() {
                out = Some(PathBuf::from(a));
            } else {
                url = Some(a.clone());
            }
        }
        _ => {
            let a = &pos[0];
            let b = &pos[1];
            if a.ends_with(".dcast") {
                if out.is_none() {
                    out = Some(PathBuf::from(a));
                }
                url = Some(b.clone());
            } else {
                url = Some(a.clone());
                if out.is_none() {
                    out = Some(PathBuf::from(b));
                }
            }
        }
    }

    (url, out.unwrap_or_else(|| PathBuf::from(default_out)))
}

fn check_output_path(path: &Path, force: bool, in_place: bool) -> Result<(), CliError> {
    if !force && !in_place && path.exists() {
        return Err(CliError::exists(&path.display().to_string()));
    }
    Ok(())
}

fn read_archive(path: &Path) -> Result<DcastArchive, CliError> {
    if !path.exists() {
        return Err(CliError::not_found(
            "FILE_NOT_FOUND",
            format!("Recording '{}' not found", path.display()),
            "Check the file path or record one with `domcast rec`.",
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| {
        CliError::not_found(
            "FILE_READ_ERROR",
            format!("Failed to read '{}': {e}", path.display()),
            "Check file permissions.",
        )
    })?;
    DcastArchive::decode(&bytes).map_err(|e| {
        CliError::bad_args(
            e.code(),
            format!("Failed to decode '{}': {e}", path.display()),
            "Ensure the file is a valid .dcast v1 archive.",
        )
    })
}

fn write_archive(path: &Path, archive: &DcastArchive) -> Result<usize, CliError> {
    let encoded = archive.encode().map_err(|e| {
        CliError::bad_args("ENCODE_FAILED", format!("Failed to encode archive: {e}"), "")
    })?;
    write_bytes(path, &encoded)
}

fn write_bytes(path: &Path, encoded: &[u8]) -> Result<usize, CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            CliError::bad_args("IO_ERROR", format!("Failed to create parent dir: {e}"), "")
        })?;
    }
    std::fs::write(path, encoded).map_err(|e| {
        CliError::bad_args(
            "IO_ERROR",
            format!("Failed to write '{}': {e}", path.display()),
            "",
        )
    })?;
    Ok(encoded.len())
}

fn infer_audio_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("m4a") | Some("mp4") => "audio/mp4",
        Some("webm") => "audio/webm",
        _ => "audio/ogg",
    }
}

/// What `rec` records with. Built from the recording flags only: streaming (`--stream`,
/// `--token`, `--control-token`, ...) never changes what is recorded.
/// A page to record is a web page: http(s), `about:blank`, or a host without a scheme. Any other
/// scheme (`file://` above all: a prompt-injected agent could put local files into a shareable
/// recording) needs `--allow-any-scheme`, which the MCP tools never pass.
fn check_record_url(url: Option<String>, allow_any: bool) -> Result<Option<String>, CliError> {
    let Some(u) = url else { return Ok(None) };
    let t = u.trim();
    // `name:` not followed by a port number is a scheme.
    let scheme = t.split_once(':').filter(|(s, rest)| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) && !rest.starts_with(|c: char| c.is_ascii_digit())
    });
    let ok = match scheme {
        None => true,
        Some((s, _)) => matches!(s.to_ascii_lowercase().as_str(), "http" | "https") || t == "about:blank",
    };
    if ok || allow_any {
        return Ok(Some(u));
    }
    Err(CliError::bad_args(
        "URL_SCHEME_REFUSED",
        format!("refusing to record '{t}': only http(s) pages are recorded by default"),
        "Pass --allow-any-scheme to record a file:// (or other non-web) URL on purpose.",
    ))
}

fn rec_record_opts(args: &RecArgs, cfg: &CliConfig, url: Option<String>) -> Result<RecordOpts, CliError> {
    let vp_str = args
        .viewport
        .as_deref()
        .or(cfg.viewport.as_deref())
        .unwrap_or("1280x800");
    let (vp_w, vp_h) = parse_viewport(vp_str)?;
    let dpr = args.dpr.or(cfg.dpr).unwrap_or(1.0);
    let scheme_str = args
        .color_scheme
        .as_deref()
        .or(cfg.color_scheme.as_deref())
        .unwrap_or("light");
    let color_scheme = parse_color_scheme(scheme_str)?;
    let emulate = args.cdp.is_none() && cfg.cdp.is_none()
        || args.viewport.is_some()
        || args.dpr.is_some()
        || args.color_scheme.is_some();
    let cdp = args.cdp.clone().or_else(|| cfg.cdp.clone());
    if args.target.is_some() && cdp.is_none() {
        return Err(CliError::bad_args(
            "TARGET_WITHOUT_CDP",
            "--target selects a tab of an existing browser and needs --cdp",
            "Pass --cdp <port|ws-url> (or set `cdp` in domcast.toml), or drop --target.",
        ));
    }
    let trace = args.trace || cfg.trace.unwrap_or(false);
    Ok(RecordOpts {
        url,
        cdp_endpoint: cdp,
        target: args.target.clone(),
        emulate,
        viewport_w: vp_w,
        viewport_h: vp_h,
        dpr,
        color_scheme,
        trace,
        headless: !args.headed,
        allow_error_pages: args.allow_error_pages,
        platform_fonts: !args.no_platform_fonts,
        ..Default::default()
    })
}

async fn cmd_rec(
    args: RecArgs,
    cfg: &CliConfig,
    force: bool,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    if args.stream.is_some() {
        require_experimental("`rec --stream`", args.experimental)?;
    }
    let explicit_out = args.out.is_some() || args.pos.iter().any(|p| p.ends_with(".dcast"));
    let (url, out_path) = resolve_url_and_out(&args.pos, args.out.clone(), "recording.dcast");
    // `--stream` without an output streams only; with one, the recording is also saved.
    let write_file = args.stream.is_none() || explicit_out;
    let journal = domcast_stream::journal::journal_path(&out_path);
    if write_file {
        check_output_path(&out_path, force, false)?;
        if !force && journal.exists() {
            let mut e = CliError::exists(&journal.display().to_string());
            e.hint = format!("A recording was interrupted there: recover it with `domcast repair {}`, or pass --force to start over.", journal.display());
            e.next_commands = vec![format!("domcast repair {}", journal.display())];
            return Err(e);
        }
    }

    let max_dur_ms = match args.duration {
        Some(ref d) => Some(parse_duration_ms(d)?),
        None => None,
    };
    let url = check_record_url(url, args.allow_any_scheme)?;
    let record_opts = rec_record_opts(&args, cfg, url)?;

    if !quiet && write_file {
        eprintln!("domcast recording to {} ...", out_path.display());
    }

    let live = match &args.stream {
        Some(addr) => Some(
            stream::start(stream::Args {
                addr,
                token: args.token.clone(),
                control_token: args.control_token.clone(),
                allow_origins: args.allow_origin.clone(),
                redact: args.redact.as_deref(),
            })
            .await?,
        ),
        None => None,
    };
    // The file is redacted at stop, with or without a stream (which redacts what it sends with
    // the same rules as it goes): what is recorded never depends on who watches.
    let redact = args.redact.as_deref().map(stream::read_rules).transpose()?;
    let mut taps: Vec<Box<dyn domcast_cdp::engine::Tap>> = Vec::new();
    // The journal: what a killed recorder leaves to recover (`domcast repair`). It holds the
    // published (redacted) events, never the raw ones.
    if write_file {
        let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let opts = domcast_stream::PublishOpts { redact: redact.clone() };
        let tap = domcast_stream::journal::JournalTap::create(&journal, opts, &created_at, &format!("domcast/{}", env!("CARGO_PKG_VERSION")))
            .map_err(|e| CliError::bad_args("IO_ERROR", format!("cannot write the journal '{}': {e}", journal.display()), "Check the output directory."))?;
        taps.push(Box::new(tap));
    }
    let live = match live {
        Some((l, t)) => {
            taps.push(Box::new(t));
            Some(l)
        }
        None => None,
    };
    let tap = (!taps.is_empty()).then(|| Box::new(taps) as Box<dyn domcast_cdp::engine::Tap>);

    let recorder = match CdpRecorder::start_with_tap(record_opts, tap).await {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&journal);
            return Err(session::recorder_start_error(e));
        }
    };
    // Progress (stderr, also in --json mode): the first keyframe is captured, so anything that
    // happens from now on is recorded. Scripts driving the page can wait for this line.
    if !quiet && recorder.has_keyframe().await {
        eprintln!("domcast: recording");
    }

    if let Some(l) = &live {
        if args.control_token.is_some() {
            l.set_control(recorder.session());
        }
        if !quiet {
            eprintln!("domcast streaming at {}", l.viewer_url());
            eprintln!("  watch: domcast play --experimental '{}'", l.viewer_url());
        }
    }

    let cdp_url = recorder.cdp_ws_url().to_string();

    if !args.cmd.is_empty() {
        let mut child = tokio::process::Command::new(&args.cmd[0])
            .args(&args.cmd[1..])
            .env("DOMCAST_CDP_URL", &cdp_url)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                CliError::bad_args(
                    "CMD_SPAWN_FAILED",
                    format!("Failed to launch wrapped command '{}': {e}", args.cmd[0]),
                    "Check that the command exists and is executable.",
                )
            })?;

        tokio::select! {
            _ = child.wait() => {}
            _ = tokio::signal::ctrl_c() => {
                let _ = child.kill().await;
            }
        }
    } else if let Some(dur_ms) = max_dur_ms {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(dur_ms)) => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    } else {
        wait_for_shutdown_signal().await;
    }

    if !quiet {
        eprintln!("finalizing recording...");
    }

    let (mut archive, report) = recorder.stop_with_report().await.map_err(recorder_stop_error)?;
    let stream_stats = match &live {
        Some(l) => {
            l.drain(Duration::from_secs(3)).await;
            Some(l.stats())
        }
        None => None,
    };
    if let Some(spec) = &redact {
        domcast_opt::patch(&mut archive, spec, &Default::default())
            .map_err(|e| CliError::bad_args("REDACT_FAILED", e.to_string(), ""))?;
    }
    if !write_file {
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&json!({ "ok": true, "stream": stream_stats })).unwrap());
        } else if !quiet {
            eprintln!("stream ended");
        }
        return Ok(());
    }

    if let Some(ref audio_path) = args.audio {
        let audio_bytes = std::fs::read(audio_path).map_err(|e| {
            CliError::not_found(
                "AUDIO_NOT_FOUND",
                format!("Failed to read audio file '{}': {e}", audio_path.display()),
                "Check the --audio path.",
            )
        })?;
        archive = edit(
            &archive,
            &EditOpts {
                audio_additions: vec![AudioAddition {
                    bytes: audio_bytes,
                    mime: infer_audio_mime(audio_path).to_string(),
                    start_ms: 0,
                    kind: AudioKind::Narration,
                    gain: None,
                }],
                ..Default::default()
            },
        )
        .map_err(|e| CliError::bad_args("AUDIO_ATTACH_FAILED", e.to_string(), ""))?;
    }

    if args.opt {
        archive = optimize_no_bigger(&archive, None, &OptimizeOpts::default())
            .map_err(|e| CliError::bad_args("OPT_FAILED", e.to_string(), ""))?
            .archive;
    }

    let bytes = write_archive(&out_path, &archive)?;
    // The file holds everything now (redacted with the whole recording known).
    let _ = std::fs::remove_file(&journal);
    let summary = inspect_summary(&archive.doc);
    let duration_ms = archive.doc.meta.duration_ms.max(summary.duration_ms);

    // Saved either way; a recording that drifted from the page or coalesced states away
    // beyond the lag bound is reported as a failure, never as ok.
    let faithful = report.self_check.as_ref().is_some_and(|c| c.ok) && capture_faithful(&report.reads) && report.lost.is_empty();
    let result = json!({
        "ok": faithful,
        "file": out_path.display().to_string(),
        "bytes": bytes,
        "duration_ms": duration_ms,
        "pages": summary.pages.len(),
        "clicks": summary.clicks.len(),
        "markers": summary.markers.len(),
        "assets": summary.stats.assets,
        "self_check": report.self_check,
        "capture": report.reads,
        "stream": stream_stats,
        "unresolved_refs": report.unresolved.len(),
        "lost_assets": report.lost,
        "frames_loading_at_stop": report.frames_loading_at_stop,
    });
    if !faithful {
        return Err(CliError::policy(
            "CAPTURE_NOT_FAITHFUL",
            format!(
                "saved {}, but the recording is not faithful to the page (self_check ok={}, late_reads={} over {} ms, drift={}, unreadable_frames={}, lost_assets={}{})",
                out_path.display(),
                report.self_check.as_ref().is_some_and(|c| c.ok),
                report.reads.late_reads,
                report.reads.lag_bound_ms,
                report.reads.drift,
                report.reads.unreadable_frames,
                report.lost.len(),
                lost_list(&report.lost)
            ),
            if report.lost.is_empty() {
                "The page changed faster than it could be read, or a change was missed; see `capture` and report the URL."
            } else {
                LOST_HINT
            },
        )
        .with_result(result));
    }
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    } else {
        println!(
            "saved {} ({} bytes, {:.2}s, {} pages, {} assets)",
            out_path.display(),
            bytes,
            duration_ms as f64 / 1000.0,
            summary.pages.len(),
            summary.stats.assets
        );
    }
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn cmd_start(args: StartArgs, cfg: &CliConfig, json_mode: bool) -> Result<(), CliError> {
    let (url, _) = resolve_url_and_out(&args.pos, None, "recording.dcast");
    let url = check_record_url(url, args.allow_any_scheme)?;
    let session_id = args
        .session
        .unwrap_or_else(session::generate_session_id);
    let vp_str = args
        .viewport
        .as_deref()
        .or(cfg.viewport.as_deref())
        .unwrap_or("1280x800");
    let (vp_w, vp_h) = parse_viewport(vp_str)?;
    let dpr = args.dpr.or(cfg.dpr).unwrap_or(1.0);
    let scheme_str = args
        .color_scheme
        .as_deref()
        .or(cfg.color_scheme.as_deref())
        .unwrap_or("light");
    let color_scheme = parse_color_scheme(scheme_str)?;
    // Attaching to a user's tab keeps its real viewport unless one is asked for explicitly.
    let emulate = args.cdp.is_none() && cfg.cdp.is_none()
        || args.viewport.is_some()
        || args.dpr.is_some()
        || args.color_scheme.is_some();
    let cdp = args.cdp.or_else(|| cfg.cdp.clone());
    if args.target.is_some() && cdp.is_none() {
        return Err(CliError::bad_args(
            "TARGET_WITHOUT_CDP",
            "--target selects a tab of an existing browser and needs --cdp",
            "Pass --cdp <port|ws-url> (or set `cdp` in domcast.toml), or drop --target.",
        ));
    }
    let trace = args.trace || cfg.trace.unwrap_or(false);

    let sf = session::start_detached_session(
        &session_id,
        &RecordOpts {
            url,
            cdp_endpoint: cdp,
            target: args.target,
            emulate,
            viewport_w: vp_w,
            viewport_h: vp_h,
            dpr,
            color_scheme,
            trace,
            ..Default::default()
        },
    )
    .await?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "session": sf.id,
                "pid": sf.pid,
                "control_port": sf.control_port,
            }))
            .unwrap()
        );
    } else {
        println!("started session {} (pid {})", sf.id, sf.pid);
    }
    Ok(())
}

async fn cmd_mark(args: MarkArgs, json_mode: bool) -> Result<(), CliError> {
    let sf = session::load_session(args.session.as_deref())?;
    let data = match args.data {
        Some(ref s) => Some(serde_json::from_str::<Value>(s).map_err(|e| {
            CliError::bad_args(
                "INVALID_JSON",
                format!("Invalid --data JSON: {e}"),
                "Pass a valid JSON string like '{\"step\":1}'.",
            )
        })?),
        None => None,
    };
    let resp = session::send_mark(
        &sf,
        &args.name,
        args.label.as_deref(),
        args.selector.as_deref(),
        data,
    )
    .await?;
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
    } else {
        let t_ms = resp.get("t_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        println!("marked '{}' @{:.2}s", args.name, t_ms as f64 / 1000.0);
    }
    Ok(())
}

async fn cmd_stop(args: StopArgs, force: bool, json_mode: bool) -> Result<(), CliError> {
    check_output_path(&args.out, force, false)?;
    let sf = session::load_session(args.session.as_deref())?;
    let resp = session::send_stop(&sf, &args.out, args.opt).await?;
    // Saved either way, as `rec` does; a file the page shows and the recording lacks is a failure.
    let lost: Vec<domcast_cdp::engine::LostAsset> = serde_json::from_value(resp["lost_assets"].clone()).unwrap_or_default();
    if !lost.is_empty() {
        return Err(CliError::policy(
            "CAPTURE_NOT_FAITHFUL",
            format!("saved {}, but the recording lacks files the page shows (lost_assets={}{})", args.out.display(), lost.len(), lost_list(&lost)),
            LOST_HINT,
        )
        .with_result(resp));
    }

    if args.verify {
        let archive = read_archive(&args.out)?;
        let violations = verify_invariants(&archive);
        if !violations.is_empty() {
            return Err(CliError::policy(
                "VERIFY_FAILED",
                format!("{} invariant violation(s) after stop", violations.len()),
                "Run `domcast verify <file> --json` for details.",
            ));
        }
    }

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&resp).unwrap());
    } else {
        let bytes = resp.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
        let dur_ms = resp.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        println!(
            "stopped session {} -> {} ({} bytes, {:.2}s)",
            sf.id,
            args.out.display(),
            bytes,
            dur_ms as f64 / 1000.0
        );
    }
    Ok(())
}

fn cmd_opt(
    args: OptArgs,
    cfg: &CliConfig,
    force: bool,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    let out_path = if args.in_place {
        args.input.clone()
    } else {
        args.out.unwrap_or_else(|| args.input.with_extension("opt.dcast"))
    };
    if !args.dry_run {
        check_output_path(&out_path, force, args.in_place)?;
    }

    let mut archive = read_archive(&args.input)?;
    let kf_ms = match args.keyframe_every.as_deref().or(cfg.keyframe_every.as_deref()) {
        Some(s) => parse_duration_ms(s)?,
        None => 5000,
    };
    let opts = OptimizeOpts {
        webp_quality: args.webp_quality.or(cfg.webp_quality).unwrap_or(82),
        keyframe_every_ms: kf_ms,
        subset_fonts: !args.no_fonts,
        transcode_webp: !args.no_webp,
        ..Default::default()
    };

    // Never bigger than the input file (or, with provenance stripped, than the stripped input).
    let input_bytes = std::fs::read(&args.input).map_err(|e| CliError::not_found("FILE_NOT_FOUND", e.to_string(), ""))?;
    if args.strip_provenance {
        for entry in archive.doc.assets.values_mut() {
            entry.orig_url = None;
        }
    }
    let lean = optimize_no_bigger(&archive, (!args.strip_provenance).then_some(input_bytes.as_slice()), &opts)
        .map_err(|e| CliError::bad_args("OPT_FAILED", e.to_string(), ""))?;
    let stats = &lean.stats;

    let bytes_before = input_bytes.len() as u64;
    let bytes_after = lean.bytes.len() as u64;
    if !args.dry_run {
        write_bytes(&out_path, &lean.bytes)?;
    }

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "file": out_path.display().to_string(),
                "dry_run": args.dry_run,
                "bytes_before": bytes_before,
                "bytes_after": bytes_after,
                "kept_input": lean.kept_input,
                "skipped": lean.skipped,
                "stats": stats,
            }))
            .unwrap()
        );
    } else if !quiet {
        println!(
            "{} {} -> {} bytes ({} assets -> {}, {} fonts subsetted, {} webp)",
            if args.dry_run { "would optimize" } else { "optimized" },
            bytes_before,
            bytes_after,
            stats.assets_before,
            stats.assets_after,
            stats.fonts_subsetted,
            stats.webp_converted
        );
    }
    Ok(())
}

fn cmd_patch(
    args: PatchArgs,
    force: bool,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    let out_path = if args.in_place {
        args.input.clone()
    } else {
        args.out.unwrap_or_else(|| args.input.with_extension("patched.dcast"))
    };
    if !args.dry_run {
        check_output_path(&out_path, force, args.in_place)?;
    }

    let mut archive = read_archive(&args.input)?;

    let duration = archive.doc.computed_duration_ms();
    let range: Option<[u64; 2]> = if let Some(ref r) = args.range {
        let (s, e) = within_recording(parse_range_ms(r)?, duration, "--range")?;
        Some([s, e])
    } else if args.from.is_some() || args.to.is_some() {
        let s = match args.from {
            Some(ref f) => parse_duration_ms(f)?,
            None => 0,
        };
        let e = match args.to {
            Some(ref t) => parse_duration_ms(t)?,
            None => u64::MAX,
        };
        if s > e {
            return Err(CliError::bad_args(
                "INVALID_RANGE",
                format!("--from ({s}ms) > --to ({e}ms)"),
                "Ensure --from <= --to.",
            ));
        }
        let (s, e) = within_recording((s, e), duration, "--from/--to")?;
        Some([s, e])
    } else {
        None
    };

    let mut ops: Vec<PatchOp> = Vec::new();
    if let Some(ref spec_path) = args.spec {
        let raw = std::fs::read_to_string(spec_path).map_err(|e| {
            CliError::not_found(
                "SPEC_NOT_FOUND",
                format!("Failed to read patch spec '{}': {e}", spec_path.display()),
                "Check the --spec file path.",
            )
        })?;
        let spec: PatchSpec = serde_json::from_str(&raw).map_err(|e| {
            CliError::bad_args(
                "INVALID_SPEC",
                format!("Invalid patch spec JSON '{}': {e}", spec_path.display()),
                "Verify patches.json matches the { \"ops\": [...] } schema.",
            )
        })?;
        ops.extend(spec.ops);
    }

    for sel in args.redact {
        ops.push(PatchOp::Redact {
            selector: Some(sel),
            pattern: None,
            placeholder: Some("••••-••••".into()),
            blur_class: None,
            blur: false,
            range,
        });
    }
    for re in args.redact_regex {
        let pat = if re.starts_with("re:/") {
            re
        } else {
            format!("re:/{re}/")
        };
        ops.push(PatchOp::Redact {
            selector: None,
            pattern: Some(pat),
            placeholder: Some("[REDACTED]".into()),
            blur_class: None,
            blur: false,
            range,
        });
    }
    for sel in args.blur {
        ops.push(PatchOp::Redact {
            selector: Some(sel),
            pattern: None,
            placeholder: Some("••••••".into()),
            blur_class: None,
            blur: true,
            range,
        });
    }
    for sel in args.remove {
        ops.push(PatchOp::Remove {
            selector: sel,
            range,
        });
    }
    for kv in args.set_text {
        let Some((sel, val)) = kv.split_once('=') else {
            return Err(CliError::bad_args(
                "INVALID_SET_TEXT",
                format!("Invalid --set-text '{kv}': expected 'selector=value'"),
                "Example: --set-text '#heading=Demo App'",
            ));
        };
        ops.push(PatchOp::Redact {
            selector: Some(sel.to_string()),
            pattern: None,
            placeholder: Some(val.to_string()),
            blur_class: None,
            blur: false,
            range,
        });
    }
    for kv in args.set_attr {
        let Some((lhs, val)) = kv.split_once('=') else {
            return Err(CliError::bad_args(
                "INVALID_SET_ATTR",
                format!("Invalid --set-attr '{kv}': expected 'selector@attr=value'"),
                "Example: --set-attr '.card@data-featured=true'",
            ));
        };
        let Some((sel, attr)) = lhs.rsplit_once('@') else {
            return Err(CliError::bad_args(
                "INVALID_SET_ATTR",
                format!("Invalid --set-attr '{kv}': missing '@attr'"),
                "Example: --set-attr '.card@data-featured=true'",
            ));
        };
        ops.push(PatchOp::Set {
            selector: sel.to_string(),
            attr: attr.to_string(),
            value: Some(val.to_string()),
            range,
        });
    }
    for kv in args.replace {
        let Some((pat, with)) = kv.split_once('=') else {
            return Err(CliError::bad_args(
                "INVALID_REPLACE",
                format!("Invalid --replace '{kv}': expected 'match=replacement'"),
                "Example: --replace 'real@corp.com=alex@acme.dev'",
            ));
        };
        ops.push(PatchOp::Replace {
            pattern: pat.to_string(),
            with: with.to_string(),
            selector: None,
            range,
        });
    }

    // The text rules' own patterns: `--verify-no-pii` also requires that none of them still
    // matches anywhere (a replacement that reintroduces its own pattern is not a residue).
    let own_patterns: Vec<String> = ops
        .iter()
        .filter_map(|op| match op {
            PatchOp::Redact { pattern: Some(p), placeholder, .. } => {
                Some((p.clone(), placeholder.clone().unwrap_or_default()))
            }
            PatchOp::Replace { pattern, with, .. } => Some((pattern.clone(), with.clone())),
            _ => None,
        })
        .filter(|(p, with)| !pattern_matches(p, with).unwrap_or(true))
        .map(|(p, _)| p)
        .collect();
    let report = patch(
        &mut archive,
        &PatchSpec { ops },
        &PatchOpts {
            dry_run: args.dry_run,
        },
    )
    .map_err(|e| {
        CliError::bad_args(
            "INVALID_PATCH",
            e.to_string(),
            "Check your CSS selector or regex syntax.",
        )
    })?;

    if args.verify_no_pii {
        let mut findings = verify_no_pii(&archive);
        findings.extend(verify_patterns(&archive, &own_patterns).unwrap_or_default());
        if !findings.is_empty() {
            let summary = format!(
                "PII verification failed: {} residual finding(s) detected (first: {:?} at {})",
                findings.len(),
                findings[0].kind,
                findings[0].location
            );
            return Err(CliError::policy(
                "PII_DETECTED",
                summary,
                "Add --redact, --redact-regex, or --replace rules and re-run with --verify-no-pii.",
            )
            .with_next([format!(
                "domcast inspect {} --json",
                args.input.display()
            )]));
        }
    }

    let bytes = if args.dry_run {
        0
    } else {
        write_archive(&out_path, &archive)?
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "file": out_path.display().to_string(),
                "bytes": bytes,
                "report": report,
            }))
            .unwrap()
        );
    } else if !quiet {
        println!(
            "{} {} ({} match(es))",
            if args.dry_run { "dry-run" } else { "patched" },
            out_path.display(),
            report.total_matches
        );
    }
    Ok(())
}

fn cmd_edit(
    args: EditArgs,
    force: bool,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    let out_path = if args.in_place {
        args.input.clone()
    } else {
        args.out.unwrap_or_else(|| args.input.with_extension("edited.dcast"))
    };
    if !args.dry_run {
        check_output_path(&out_path, force, args.in_place)?;
    }

    let mut archive = read_archive(&args.input)?;
    let mut opts = EditOpts::default();

    let duration = archive.doc.computed_duration_ms();
    if let Some(ref t) = args.trim {
        opts.trim = Some(within_recording(parse_range_ms(t)?, duration, "--trim")?);
    }
    for c in &args.cut {
        opts.cuts.push(within_recording(parse_range_ms(c)?, duration, "--cut")?);
    }
    if let Some(ref idle) = args.compress_idle {
        opts.compress_idle = Some(compress_idle_opts(parse_duration_ms(idle)?));
    }
    for sp in &args.speed {
        match parse_speed_spec(sp)? {
            SpeedSpec::Global(f) => opts.speed = Some(f),
            SpeedSpec::Range(s, e, f) => opts.speed_ranges.push((s, e, f)),
        }
    }
    if let Some(ref audio_path) = args.audio {
        let audio_bytes = std::fs::read(audio_path).map_err(|e| {
            CliError::not_found(
                "AUDIO_NOT_FOUND",
                format!("Failed to read audio '{}': {e}", audio_path.display()),
                "Check the --audio path.",
            )
        })?;
        let offset_ms = match args.audio_offset {
            Some(ref s) => parse_duration_ms(s)?,
            None => 0,
        };
        opts.audio_additions.push(AudioAddition {
            bytes: audio_bytes,
            mime: infer_audio_mime(audio_path).to_string(),
            start_ms: offset_ms,
            kind: AudioKind::Narration,
            gain: None,
        });
    }

    if args.mute {
        archive.doc.audio.clear();
        archive.flags &= !FLAG_HAS_AUDIO;
    }

    let edited = edit(&archive, &opts)
        .map_err(|e| CliError::bad_args("EDIT_FAILED", e.to_string(), ""))?;
    let bytes = if args.dry_run {
        0
    } else {
        write_archive(&out_path, &edited)?
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "file": out_path.display().to_string(),
                "dry_run": args.dry_run,
                "bytes": bytes,
                "duration_ms": edited.doc.computed_duration_ms(),
            }))
            .unwrap()
        );
    } else if !quiet {
        println!(
            "{} {} ({:.2}s, {} bytes)",
            if args.dry_run { "would edit" } else { "edited" },
            out_path.display(),
            edited.doc.computed_duration_ms() as f64 / 1000.0,
            bytes
        );
    }
    Ok(())
}

fn cmd_concat(args: ConcatArgs, force: bool, json_mode: bool) -> Result<(), CliError> {
    check_output_path(&args.out, force, false)?;
    let mut archives = Vec::with_capacity(args.inputs.len());
    for p in &args.inputs {
        archives.push(read_archive(p)?);
    }
    let merged = concat(archives)
        .map_err(|e| CliError::bad_args("CONCAT_FAILED", e.to_string(), ""))?;
    let bytes = write_archive(&args.out, &merged)?;
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "file": args.out.display().to_string(),
                "bytes": bytes,
                "inputs": args.inputs.len(),
                "duration_ms": merged.doc.computed_duration_ms(),
                "pages": merged.doc.meta.pages.len(),
            }))
            .unwrap()
        );
    } else {
        println!(
            "concatenated {} files -> {} ({} bytes, {:.2}s)",
            args.inputs.len(),
            args.out.display(),
            bytes,
            merged.doc.computed_duration_ms() as f64 / 1000.0
        );
    }
    Ok(())
}

/// A journal holds the published events and assets up to the kill (redacted as a stream sends
/// them); the `.dcast` made from it must pass `verify`, or nothing is written.
fn cmd_repair(args: RepairArgs, force: bool, json_mode: bool) -> Result<(), CliError> {
    let out = args.out.clone().unwrap_or_else(|| match args.input.to_str().and_then(|s| s.strip_suffix(".journal")) {
        Some(s) => PathBuf::from(s),
        None => args.input.with_extension("dcast"),
    });
    check_output_path(&out, force, false)?;
    let bytes = std::fs::read(&args.input).map_err(|e| {
        CliError::not_found("FILE_NOT_FOUND", format!("cannot read journal '{}': {e}", args.input.display()), "Pass the `.journal` file a killed `domcast rec` left next to its output.")
    })?;
    let (archive, rep) = domcast_stream::journal::recover(&bytes).map_err(|e| {
        CliError::bad_args("INVALID_JOURNAL", format!("cannot recover '{}': {e}", args.input.display()), "A journal that ended before the first keyframe holds nothing to recover.")
    })?;
    let encoded = archive.encode().map_err(|e| CliError::bad_args("ENCODE_FAILED", e.to_string(), ""))?;
    let back = DcastArchive::decode(&encoded).map_err(|e| CliError::bad_args("ENCODE_FAILED", e.to_string(), ""))?;
    let report = verify_archive(&back);
    if !report.ok {
        return Err(CliError::policy(
            "VERIFY_FAILED",
            format!("the recovered recording does not verify: {:?}", report.violations.iter().map(|v| &v.code).collect::<Vec<_>>()),
            "Nothing was written. Report the journal (it holds redacted content only).",
        ));
    }
    let written = write_bytes(&out, &encoded)?;
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "ok": true, "file": out.display().to_string(), "bytes": written, "recovered": rep })).unwrap()
        );
    } else {
        let how = if rep.complete { "complete" } else { "interrupted" };
        println!(
            "recovered {} ({how}: {} events to {:.2}s, {} assets) -> {} ({written} bytes)",
            args.input.display(),
            rep.events,
            rep.end_ms as f64 / 1000.0,
            rep.assets,
            out.display()
        );
    }
    Ok(())
}

async fn cmd_inspect(args: InspectArgs, json_mode: bool) -> Result<(), CliError> {
    let archive = read_archive(&args.input)?;

    if args.to_playwright {
        let code = generate_playwright_test(&archive.doc);
        if let Some(ref out_path) = args.out {
            std::fs::write(out_path, &code).map_err(|e| {
                CliError::bad_args("IO_ERROR", format!("Failed to write test: {e}"), "")
            })?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "file": out_path.display().to_string(),
                        "bytes": code.len(),
                    }))
                    .unwrap()
                );
            } else {
                println!("wrote Playwright test to {}", out_path.display());
            }
        } else {
            print!("{code}");
        }
        return Ok(());
    }

    if args.assets {
        let mut entries: Vec<Value> = archive
            .doc
            .assets
            .iter()
            .map(|(k, e)| {
                json!({
                    "hash": k,
                    "mime": e.mime,
                    "bytes": e.len,
                    "orig_url": e.orig_url,
                })
            })
            .collect();
        entries.sort_by_key(|v| std::cmp::Reverse(v.get("bytes").and_then(|b| b.as_u64()).unwrap_or(0)));
        let total: u64 = archive.doc.assets.values().map(|e| e.len).sum();
        if json_mode {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "count": entries.len(),
                    "total_bytes": total,
                    "assets": entries,
                }))
                .unwrap()
            );
        } else {
            println!("{} assets ({} bytes total)", entries.len(), total);
            for e in entries {
                println!(
                    "  {}  {:>8} B  {}",
                    e["hash"].as_str().unwrap_or(""),
                    e["bytes"].as_u64().unwrap_or(0),
                    e["mime"].as_str().unwrap_or("")
                );
            }
        }
        return Ok(());
    }

    if args.console {
        let logs: Vec<Value> = archive
            .doc
            .events
            .iter()
            .filter_map(|ev| match &ev.payload {
                EventPayload::Log(l) => Some(json!({
                    "t_ms": ev.t,
                    "level": l.lvl,
                    "text": l.text,
                })),
                _ => None,
            })
            .collect();
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&logs).unwrap());
        } else if logs.is_empty() {
            println!("no console events recorded");
        } else {
            for l in logs {
                println!(
                    "@{:.2}s [{}] {}",
                    l["t_ms"].as_u64().unwrap_or(0) as f64 / 1000.0,
                    l["level"].as_str().unwrap_or("log"),
                    l["text"].as_str().unwrap_or("")
                );
            }
        }
        return Ok(());
    }

    if args.network {
        let net: Vec<Value> = archive
            .doc
            .events
            .iter()
            .filter_map(|ev| match &ev.payload {
                EventPayload::Net(n) => Some(json!({
                    "t_ms": ev.t,
                    "method": n.method,
                    "url": n.url,
                    "status": n.status,
                    "dur_ms": n.dur_ms,
                })),
                _ => None,
            })
            .collect();
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&net).unwrap());
        } else if net.is_empty() {
            println!("no network events recorded");
        } else {
            for n in net {
                println!(
                    "@{:.2}s {} {} -> {} ({}ms)",
                    n["t_ms"].as_u64().unwrap_or(0) as f64 / 1000.0,
                    n["method"].as_str().unwrap_or(""),
                    n["url"].as_str().unwrap_or(""),
                    n["status"].as_u64().unwrap_or(0),
                    n["dur_ms"].as_u64().unwrap_or(0)
                );
            }
        }
        return Ok(());
    }

    if let Some(ref q) = args.search {
        let hits = search_timeline(&archive.doc, q);
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&hits).unwrap());
        } else if hits.is_empty() {
            println!("no matches for '{q}'");
        } else {
            for h in hits {
                println!(
                    "@{:.2}s [n{}] {}",
                    h.t_ms as f64 / 1000.0,
                    h.node_id,
                    h.snippet
                );
            }
        }
        return Ok(());
    }

    if let Some(ref diff_range) = args.diff {
        let duration = archive.doc.computed_duration_ms();
        let (t1, t2) = parse_range_ms(diff_range)?;
        let (t1, t2) = (time_within_recording(t1, duration, "--diff start")?, time_within_recording(t2.min(duration), duration, "--diff end")?);
        let diff = inspect_diff(&archive.doc, t1, t2).map_err(|e| {
            CliError::bad_args("DIFF_FAILED", e.to_string(), "Check timestamp range against recording duration.")
        })?;
        if json_mode {
            println!("{}", serde_json::to_string_pretty(&diff).unwrap());
        } else {
            print!("{}", format_diff(&diff));
        }
        return Ok(());
    }

    if let Some(ref at_str) = args.at {
        let t_ms = time_within_recording(parse_duration_ms(at_str)?, archive.doc.computed_duration_ms(), "--at")?;
        let around = match args.around {
            Some(ref s) => {
                let cleaned = s.trim().trim_start_matches(['n', 'N']);
                Some(cleaned.parse::<u32>().map_err(|_| {
                    CliError::bad_args(
                        "INVALID_NODE_ID",
                        format!("Invalid --around node ID '{s}'"),
                        "Example: --around n42",
                    )
                })?)
            }
            None => None,
        };
        let opts = InspectAtOpts {
            selector: args.selector.clone(),
            around,
            depth: args.depth,
            raw_html: args.raw_html,
            max_chars: args.max_chars,
        };
        let res = inspect_at(&archive.doc, t_ms, &opts).map_err(|e| {
            match e {
                domcast_format::DcastError::InvalidSelector(msg) => {
                    CliError::bad_args("INVALID_SELECTOR", msg, "Fix the CSS selector syntax.")
                }
                domcast_format::DcastError::NoKeyframe { .. } => {
                    CliError::not_found("NO_KEYFRAME", e.to_string(), "Pass a timestamp >= 0s within the recording.")
                }
                other => CliError::bad_args("INSPECT_FAILED", other.to_string(), ""),
            }
        })?;
        if args.selector.is_some() && !res.has_nodes() {
            return Err(CliError::not_found(
                "SELECTOR_NOT_FOUND",
                format!(
                    "Selector '{}' matched 0 nodes at {:.2}s in {}",
                    args.selector.as_deref().unwrap_or(""),
                    t_ms as f64 / 1000.0,
                    args.input.display()
                ),
                "Inspect the full tree without --selector to find valid elements.",
            )
            .with_next([format!("domcast inspect {} --at {at_str}", args.input.display())]));
        }
        if res.truncated {
            eprintln!(
                "notice: output truncated at {} chars; narrow with --selector or --depth, or raise --max-chars",
                args.max_chars
            );
        }
        // Geometry is not stored in a recording: lay the replay out at `t` (same engine).
        let layout = if args.boxes || args.styles {
            let ids: Vec<u32> = NODE_REF_RE
                .captures_iter(&res.content)
                .filter_map(|c| c[1].parse().ok())
                .collect::<std::collections::BTreeSet<u32>>()
                .into_iter()
                .take(2000)
                .collect();
            let bytes = archive.encode().map_err(|e| CliError::bad_args("ENCODE_FAILED", e.to_string(), ""))?;
            Some(
                domcast_cdp::layout_at(&archive, &bytes, &player_with_media(), t_ms, &ids, args.styles)
                    .await
                    .map_err(|e| CliError::browser("LAYOUT_FAILED", e.to_string(), "Boxes come from replaying in Chrome; ensure Chrome is installed."))?,
            )
        } else {
            None
        };
        if json_mode {
            let mut v = serde_json::to_value(&res).unwrap();
            if let Some(l) = &layout {
                v["layout"] = serde_json::to_value(l).unwrap();
            }
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
        } else {
            match &layout {
                Some(l) => println!("{}", annotate_layout(&res.content, l)),
                None => println!("{}", res.content),
            }
        }
        return Ok(());
    }

    // Default Level 1 summary.
    let summary = inspect_summary(&archive.doc);
    if json_mode {
        if let Some(ref fields_str) = args.fields {
            println!(
                "{}",
                serde_json::to_string_pretty(&filter_summary_fields(&summary, fields_str)).unwrap()
            );
        } else {
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }
    } else {
        print!("{}", format_summary(&summary));
    }
    Ok(())
}

async fn cmd_export(
    args: ExportArgs,
    force: bool,
    quiet: bool,
    json_mode: bool,
) -> Result<(), CliError> {
    check_output_path(&args.out, force, false)?;
    let (retarget_vp, retarget_scheme) =
        primitives::retarget_flags(args.viewport.as_deref(), args.theme.as_deref())?;
    let html_out = matches!(
        args.to.as_deref().map(|s| s.to_ascii_lowercase()).or_else(|| {
            args.out.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase())
        }).as_deref(),
        Some("html" | "htm")
    );
    if !html_out && (args.at.is_some() || retarget_vp.is_some() || retarget_scheme.is_some()) {
        return Err(CliError::bad_args(
            "UNSUPPORTED_FLAG",
            "--at, --viewport and --theme apply to HTML export only",
            "Export to a .html file (or pass --to html).",
        ));
    }
    if args.at.is_some() {
        return primitives::export_frozen(
            &args.input,
            &args.out,
            args.at.as_deref(),
            retarget_vp,
            retarget_scheme,
            quiet,
            json_mode,
        );
    }
    let mut archive = read_archive(&args.input)?;
    // Experimental retarget: the embedded recording itself is rewritten, so the bundled player
    // needs no extra code.
    domcast_format::retarget_document(&mut archive.doc, retarget_vp, retarget_scheme);
    let dcast_bytes = archive.encode().map_err(|e| {
        CliError::bad_args("ENCODE_FAILED", e.to_string(), "")
    })?;

    let target = args
        .to
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .or_else(|| {
            args.out
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
        })
        .unwrap_or_default();

    let wrapper_html = match args.wrapper {
        Some(ref wp) => {
            if wp.is_file() {
                let html = std::fs::read_to_string(wp).map_err(|e| {
                    CliError::not_found(
                        "WRAPPER_NOT_FOUND",
                        format!("Failed to read wrapper '{}': {e}", wp.display()),
                        "Check the --wrapper path.",
                    )
                })?;
                // The export carries the wrapper's local scripts and styles with it.
                Some(wrapper::inline_local(&html, wp.parent().unwrap_or(Path::new(".")))?)
            } else {
                return Err(CliError::not_found(
                    "WRAPPER_NOT_FOUND",
                    format!("Wrapper file '{}' not found", wp.display()),
                    "Pass an existing HTML wrapper file.",
                ));
            }
        }
        None => None,
    };

    match target.as_str() {
        "html" | "htm" => {
            let title = args.title.unwrap_or_else(|| {
                if archive.doc.meta.title.trim().is_empty() {
                    args.input
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("domcast recording")
                        .to_string()
                } else {
                    archive.doc.meta.title.clone()
                }
            });
            let html = build_standalone_html(
                &dcast_bytes,
                &HtmlBundleOpts {
                    title,
                    copy_mode: args.copy_mode,
                    controls: !args.no_controls,
                    search: !args.no_search,
                    autoplay: args.autoplay,
                    loop_playback: args.r#loop,
                    wrapper_html,
                },
            );
            if let Some(parent) = args.out.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CliError::bad_args("IO_ERROR", e.to_string(), "")
                })?;
            }
            std::fs::write(&args.out, &html).map_err(|e| {
                CliError::bad_args("IO_ERROR", format!("Failed to write HTML: {e}"), "")
            })?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "format": "html",
                        "file": args.out.display().to_string(),
                        "bytes": html.len(),
                    }))
                    .unwrap()
                );
            } else if !quiet {
                println!("exported {} ({} bytes)", args.out.display(), html.len());
            }
            Ok(())
        }
        "mp4" | "webm" | "gif" => {
            let format = match target.as_str() {
                "mp4" => VideoFormat::Mp4,
                "webm" => VideoFormat::Webm,
                _ => VideoFormat::Gif,
            };
            let (width, height) = match args.size {
                Some(ref s) => {
                    let (w, h) = parse_viewport(s)?;
                    (Some(w), Some(h))
                }
                None => (None, None),
            };
            if !quiet {
                eprintln!("rendering {} at {}fps...", args.out.display(), args.fps);
            }
            let report = render_video(
                &archive,
                &dcast_bytes,
                &RenderOpts {
                    output_path: args.out.clone(),
                    format,
                    fps: args.fps,
                    width,
                    height,
                    dpr: args.dpr,
                    wrapper_html,
                    player_js: player_with_media(),
                    max_duration_ms: None,
                },
            )
            .await
            .map_err(|e| {
                CliError::browser(
                    "RENDER_FAILED",
                    e.to_string(),
                    "Ensure Google Chrome and ffmpeg are installed and retry.",
                )
            })?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "format": target,
                        "file": report.output_path.display().to_string(),
                        "frames": report.frames,
                        "fps": report.fps,
                        "width": report.width,
                        "height": report.height,
                        "duration_ms": report.duration_ms,
                        "bytes": report.bytes,
                    }))
                    .unwrap()
                );
            } else if !quiet {
                println!(
                    "exported {} ({}x{} @{}fps, {} frames, {} bytes)",
                    report.output_path.display(),
                    report.width,
                    report.height,
                    report.fps,
                    report.frames,
                    report.bytes
                );
            }
            Ok(())
        }
        "md" | "guide" => {
            if !quiet {
                eprintln!("generating Markdown guide {}...", args.out.display());
            }
            let report = export_markdown_guide(
                &archive,
                &dcast_bytes,
                &GuideOpts {
                    output_md: args.out.clone(),
                    player_js: player_with_media(),
                    crop_pad: args.crop_pad,
                },
            )
            .await
            .map_err(|e| {
                CliError::browser(
                    "GUIDE_FAILED",
                    e.to_string(),
                    "Ensure Google Chrome is installed and retry.",
                )
            })?;
            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "format": "md",
                        "file": report.markdown_path.display().to_string(),
                        "assets_dir": report.assets_dir.display().to_string(),
                        "steps": report.steps,
                    }))
                    .unwrap()
                );
            } else if !quiet {
                println!(
                    "exported {} ({} steps, screenshots in {})",
                    report.markdown_path.display(),
                    report.steps,
                    report.assets_dir.display()
                );
            }
            Ok(())
        }
        other => Err(CliError::bad_args(
            "UNSUPPORTED_FORMAT",
            format!("Unsupported export format '{other}'"),
            "Use an output extension of .html, .mp4, .webm, .gif, or .md (or pass --to).",
        )),
    }
}

async fn cmd_play(args: PlayArgs) -> Result<(), CliError> {
    let live = args.is_live();
    if live {
        require_experimental("playing a live stream (ws://)", args.experimental)?;
    }
    let [input] = <[PathBuf; 1]>::try_from(args.files).map_err(|_| {
        CliError::bad_args(
            "BAD_ARGS",
            "`domcast play --browser` serves exactly one recording",
            "Pass one .dcast file.",
        )
    })?;
    if live {
        return play::run_live_viewer(input.to_string_lossy().into_owned(), args.port, args.open).await;
    }
    if !input.is_file() {
        return Err(CliError::not_found(
            "FILE_NOT_FOUND",
            format!("Recording '{}' not found", input.display()),
            "Check the file path.",
        ));
    }
    play::run_play_server(input, args.wrapper, args.port, args.open, args.watch).await
}

/// `[node=n42]` references in `inspect --at` output.
static NODE_REF_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\[node=n(\d+)\]").unwrap());

/// Appends each node's box (and styles) to its `[node=nN]` reference.
fn annotate_layout(content: &str, layout: &std::collections::BTreeMap<u32, domcast_cdp::NodeLayout>) -> String {
    NODE_REF_RE
        .replace_all(content, |c: &regex::Captures<'_>| {
            let Some(l) = c[1].parse::<u32>().ok().and_then(|id| layout.get(&id)) else {
                return c[0].to_string();
            };
            let mut out = format!("[node=n{} box={},{} {}x{}", &c[1], l.x.round(), l.y.round(), l.w.round(), l.h.round());
            if !l.visible {
                out.push_str(" not-visible");
            }
            if let Some(s) = &l.styles {
                let parts: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
                out.push_str(&format!(" style({})", parts.join("; ")));
            }
            out.push(']');
            out
        })
        .into_owned()
}

/// No state was coalesced away beyond the lag bound, the event-driven reads missed nothing, and
/// no frame was given up as unreadable.
fn capture_faithful(reads: &domcast_cdp::engine::ReadStats) -> bool {
    reads.late_reads == 0 && reads.drift == 0 && reads.unreadable_frames == 0
}

const LOST_HINT: &str = "The page shows files the browser could not give again (`lost_assets`): start the recorder before the page loads (pass the URL to `rec`/`start`), or reload the page while recording.";

/// `: <url> (<reason>); ...` of the files a recording lacks (the first few).
fn lost_list(lost: &[domcast_cdp::engine::LostAsset]) -> String {
    let mut out: Vec<String> = lost.iter().take(5).map(|l| format!("{} ({})", l.url, l.reason)).collect();
    if lost.len() > 5 {
        out.push(format!("{} more", lost.len() - 5));
    }
    if out.is_empty() { String::new() } else { format!(": {}", out.join("; ")) }
}

/// Stop failures: no captured state is its own error (exit 5) rather than an empty file.
fn recorder_stop_error(e: domcast_cdp::RecorderError) -> CliError {
    match e {
        domcast_cdp::RecorderError::NavigationFailed(_) => session::navigation_error(e),
        domcast_cdp::RecorderError::NoKeyframe => CliError::browser(
            "NO_KEYFRAME",
            e.to_string(),
            "Check that the URL loads in Chrome (DNS, TLS, auth) and record again.",
        ),
        e => CliError::browser("RECORD_STOP_FAILED", e.to_string(), "Retry the recording."),
    }
}

/// `domcast verify --live`: record, then check the stream replays to the page's final state.
async fn cmd_verify_live(args: VerifyArgs, json_mode: bool) -> Result<(), CliError> {
    let url = args.live.clone().filter(|u| !u.is_empty());
    if url.is_none() && args.cdp.is_none() {
        return Err(CliError::bad_args(
            "LIVE_NEEDS_TARGET",
            "--live needs a URL or an existing browser via --cdp",
            "Use `domcast verify --live https://example.com` or `domcast verify --live --cdp 9222`.",
        ));
    }
    let duration = parse_duration_ms(&args.duration)?;
    let recorder = CdpRecorder::start(RecordOpts {
        emulate: args.cdp.is_none(),
        url: url.clone(),
        cdp_endpoint: args.cdp.clone(),
        target: args.target.clone(),
        ..Default::default()
    })
    .await
    .map_err(session::recorder_start_error)?;
    tokio::time::sleep(Duration::from_millis(duration)).await;
    let (archive, report) = recorder.stop_with_report().await.map_err(recorder_stop_error)?;
    let violations = verify_invariants(&archive);
    let replay_ok = report.self_check.as_ref().is_some_and(|c| c.ok);
    let ok = replay_ok && capture_faithful(&report.reads) && report.lost.is_empty() && violations.is_empty();
    let result = json!({
        "ok": ok,
        "url": archive.doc.meta.url,
        "self_check": report.self_check,
        "capture": report.reads,
        "unresolved_refs": report.unresolved.len(),
        "lost_assets": report.lost,
        "frames_loading_at_stop": report.frames_loading_at_stop,
        "violations": violations,
    });
    if json_mode {
        if ok {
            println!("{}", serde_json::to_string_pretty(&result).unwrap());
        }
    } else if let Some(c) = &report.self_check {
        println!(
            "verify --live {}: replay {} ({} / {} nodes, structure {}, text {}), {} state reads avg {:.1} ms max {} ms",
            archive.doc.meta.url,
            if c.ok { "matches" } else { "DRIFTED" },
            c.replayed_nodes,
            c.expected_nodes,
            c.structure_match,
            c.text_match,
            report.reads.reads,
            report.reads.total_ms as f64 / report.reads.reads.max(1) as f64,
            report.reads.max_ms
        );
    }
    if !ok {
        return Err(CliError::policy(
            "LIVE_REPLAY_DRIFT",
            format!(
                "the recording is not faithful to the page (self_check={:?}, late_reads={}, drift={}, violations={}, lost_assets={}{})",
                report.self_check,
                report.reads.late_reads,
                report.reads.drift,
                violations.len(),
                report.lost.len(),
                lost_list(&report.lost)
            ),
            "Report the URL: the recorder's state diff or the reconstructor disagree.",
        )
        .with_result(result));
    }
    Ok(())
}

async fn cmd_verify(args: VerifyArgs, json_mode: bool) -> Result<(), CliError> {
    if args.live.is_some() {
        return cmd_verify_live(args, json_mode).await;
    }
    let input = args.input.clone().unwrap_or_default();
    let archive = read_archive(&input)?;
    let VerifyReport {
        ok: offline_ok,
        sanitized,
        violations,
        warnings,
    } = verify_archive(&archive);

    let browser_report = if args.browser {
        let bytes = archive.encode().map_err(|e| {
            CliError::bad_args("ENCODE_FAILED", e.to_string(), "")
        })?;
        let player_js = match &args.player {
            None => player_with_media(),
            Some(p) => {
                let core = std::fs::read_to_string(p).map_err(|e| CliError::not_found("PLAYER_NOT_FOUND", format!("{}: {e}", p.display()), ""))?;
                let media = p.parent().map(|d| d.join("media.min.js")).and_then(|m| std::fs::read_to_string(m).ok());
                match media {
                    Some(m) => format!("{m}\n{core}"),
                    None => core,
                }
            }
        };
        Some(
            verify_in_browser(&archive, &bytes, &player_js)
                .await
                .map_err(|e| {
                    CliError::browser(
                        "BROWSER_VERIFY_FAILED",
                        e.to_string(),
                        "Ensure Google Chrome is installed and retry.",
                    )
                })?,
        )
    } else {
        None
    };

    let browser_ok = browser_report.as_ref().map(|r| r.passed).unwrap_or(true);
    let ok = offline_ok && browser_ok;
    let result = json!({
        "ok": ok,
        "sanitized": sanitized,
        "violations": violations,
        "warnings": warnings,
        "browser": browser_report,
    });

    if json_mode {
        if ok {
            println!("{}", serde_json::to_string_pretty(&result).unwrap());
        }
    } else {
        println!(
            "verify {}: sanitized={} violations={} {}",
            input.display(),
            sanitized,
            violations.len(),
            if let Some(ref br) = browser_report {
                format!(
                    "browser_ok={} broken_imgs={} unpainted={} failed_fonts={} console_errs={} page_errs={} tile_regions_bad={}/{} state_bad={}/{} seek_latency={:.2}ms",
                    br.passed,
                    br.broken_images.len(),
                    br.unpainted.len(),
                    br.failed_fonts.len(),
                    br.console_errors.len(),
                    br.page_errors.len(),
                    br.tile_regions.iter().filter(|c| !c.ok).count(),
                    br.tile_regions.len(),
                    br.state_checks.iter().filter(|c| !c.ok).count(),
                    br.state_checks.len(),
                    br.seek_latency_ms
                )
            } else {
                String::new()
            }
        );
        for v in &violations {
            eprintln!("  [{}] {}", v.code, v.message);
        }
        for w in &warnings {
            eprintln!("  warning [{}] {}", w.code, w.message);
        }
        if let Some(br) = &browser_report {
            for e in br.console_errors.iter().chain(&br.page_errors) {
                eprintln!("  [BROWSER_ERROR] {e}");
            }
            for u in &br.unpainted {
                eprintln!("  [UNPAINTED] seek to {u}");
            }
            for c in br.state_checks.iter().filter(|c| !c.ok) {
                for m in &c.mismatches {
                    eprintln!("  [REPLAY_STATE] @{:.2}s ({}): {m}", c.t as f64 / 1000.0, c.path);
                }
            }
            for c in br.tile_regions.iter().filter(|c| !c.ok) {
                eprintln!(
                    "  [TILE_PIXELS] node {} @{:.2}s does not show its recorded pixels (ssim {:?}, mean abs diff {:?}){}",
                    c.id,
                    c.t as f64 / 1000.0,
                    c.ssim,
                    c.mad,
                    c.note.as_deref().map(|n| format!(": {n}")).unwrap_or_default()
                );
            }
        }
    }

    if !ok {
        return Err(CliError::policy(
            "VERIFY_FAILED",
            format!(
                "Verification failed (sanitized={sanitized}, violations={}, browser_ok={browser_ok})",
                violations.len()
            ),
            "Fix the reported invariant or browser replay issues and re-run `domcast verify`.",
        )
        .with_result(result));
    }
    Ok(())
}

fn cmd_skill(args: SkillArgs, json_mode: bool) -> Result<(), CliError> {
    match args.action {
        SkillAction::Show => {
            print!("{SKILL_MD}");
            Ok(())
        }
        SkillAction::Install { agent, dir } => {
            let targets: Vec<PathBuf> = if let Some(explicit) = dir {
                vec![explicit]
            } else {
                let home = dirs::home_dir().ok_or_else(|| {
                    CliError::bad_args(
                        "NO_HOME_DIR",
                        "Could not determine home directory",
                        "Pass --dir <path> explicitly.",
                    )
                })?;
                match agent.trim().to_ascii_lowercase().as_str() {
                    "claude" => vec![home.join(".claude/skills/domcast")],
                    "codex" => vec![home.join(".codex/skills/domcast")],
                    "cursor" => vec![home.join(".cursor/skills/domcast")],
                    "agy" => vec![home.join(".gemini/skills/domcast")],
                    "all" => vec![
                        home.join(".claude/skills/domcast"),
                        home.join(".codex/skills/domcast"),
                        home.join(".cursor/skills/domcast"),
                        home.join(".gemini/skills/domcast"),
                    ],
                    other => {
                        return Err(CliError::bad_args(
                            "INVALID_AGENT",
                            format!("Unknown agent '{other}'"),
                            "Expected claude, codex, cursor, agy, or all.",
                        ));
                    }
                }
            };

            let mut installed = Vec::new();
            for dest in targets {
                let refs_dir = dest.join("references");
                std::fs::create_dir_all(&refs_dir).map_err(|e| {
                    CliError::bad_args(
                        "IO_ERROR",
                        format!("Failed to create '{}': {e}", refs_dir.display()),
                        "",
                    )
                })?;
                std::fs::write(dest.join("SKILL.md"), SKILL_MD).map_err(|e| {
                    CliError::bad_args("IO_ERROR", format!("Failed to write SKILL.md: {e}"), "")
                })?;
                for (name, content) in SKILL_REFERENCES {
                    std::fs::write(refs_dir.join(name), content).map_err(|e| {
                        CliError::bad_args(
                            "IO_ERROR",
                            format!("Failed to write reference '{name}': {e}"),
                            "",
                        )
                    })?;
                }
                installed.push(dest.display().to_string());
            }

            if json_mode {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "installed": installed,
                    }))
                    .unwrap()
                );
            } else {
                for p in installed {
                    println!("installed domcast skill -> {p}");
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rec`/`start` (and so MCP `record_start`) record web pages only: a `file://` or other
    /// non-web URL needs `--allow-any-scheme` (REVIEW-V1 m7).
    #[test]
    fn record_urls_are_web_pages_unless_allowed() {
        for ok in ["https://example.com/", "http://127.0.0.1:8080/x", "localhost:3000", "example.com", "about:blank"] {
            assert_eq!(check_record_url(Some(ok.into()), false).unwrap().as_deref(), Some(ok), "{ok}");
        }
        for bad in ["file:///etc/hosts", "FILE:///etc/passwd", "data:text/html,hi", "chrome://settings", "javascript:alert(1)"] {
            let e = check_record_url(Some(bad.into()), false).unwrap_err();
            assert_eq!((e.code, e.exit_code), ("URL_SCHEME_REFUSED", 2), "{bad}");
            assert!(check_record_url(Some(bad.into()), true).is_ok(), "{bad} with the flag");
        }
        assert!(check_record_url(None, false).unwrap().is_none());
    }

    /// What `rec` records never depends on streaming flags (M8): the same recording options with
    /// or without `--stream`, `--token`, `--control-token`, `--allow-origin`.
    #[test]
    fn rec_records_the_same_with_or_without_stream_flags() {
        let opts = |extra: &[&str]| {
            let mut argv = vec!["domcast", "rec", "https://example.com", "-o", "x.dcast"];
            argv.extend_from_slice(extra);
            let Commands::Rec(args) = Cli::try_parse_from(argv).unwrap().command else { panic!() };
            format!("{:?}", rec_record_opts(&args, &CliConfig::default(), Some("https://example.com".into())).unwrap())
        };
        let plain = opts(&[]);
        for extra in [
            &["--stream"][..],
            &["--stream", "--experimental"],
            &["--stream", "9000", "--token", "v"],
            &["--stream", "--control-token", "c"],
            &["--stream", "--token", "v", "--control-token", "c", "--allow-origin", "https://a.example"],
        ] {
            assert_eq!(opts(extra), plain, "{extra:?}");
        }
    }
}
