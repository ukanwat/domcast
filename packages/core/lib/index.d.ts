/**
 * @domcast/core: domcast's Rust toolchain (domcast-format + domcast-opt) compiled to
 * WebAssembly. Every function returns the same result as the matching `domcast ... --json`
 * CLI command. Timestamps are integer milliseconds. Archives go in and come out as bytes.
 *
 * Failures reject with an `Error` whose `code` is the CLI's error code
 * (e.g. `INVALID_DCAST`, `INVALID_SELECTOR`, `SELECTOR_NOT_FOUND`, `NO_KEYFRAME`, `INVALID_RANGE`).
 */

/** `.dcast` bytes. Node `Buffer`s are accepted (they are `Uint8Array`s). */
export type Bytes = Uint8Array | ArrayBuffer | ArrayBufferView;

export interface DomcastError extends Error {
  code: string;
}

// ---------------------------------------------------------------------------
// Document (SCHEMA.md). Fields beyond these are preserved on round-trip.
// ---------------------------------------------------------------------------

export interface Viewport { w: number; h: number; dpr: number; }
export type ColorScheme = "light" | "dark";
export interface PageEntry { t: number; url: string; title: string; epoch: number; }
export interface MarkerEntry { t: number; name: string; label?: string; targetId?: number; data?: unknown; }
export interface AssetEntry { off: number; len: number; mime: string; origUrl?: string; }

export interface DcastMeta {
  createdAt: string;
  generator: string;
  title: string;
  url: string;
  viewport: Viewport;
  colorScheme: ColorScheme;
  durationMs: number;
  pages: PageEntry[];
  markers?: MarkerEntry[];
  [key: string]: unknown;
}

export type EventKind =
  | "kf" | "mut" | "css" | "inp" | "scr" | "ptr" | "sel" | "vp" | "can" | "nav" | "log" | "net" | "mark";

/** `[t_ms, kind, payload]` (see SCHEMA.md for each payload). */
export type DcastEvent = [t: number, kind: EventKind, payload: Record<string, any>];

export interface DcastDocument {
  v: number;
  meta: DcastMeta;
  assets: Record<string, AssetEntry>;
  audio?: Record<string, unknown>[];
  events: DcastEvent[];
}

export interface Decoded {
  doc: DcastDocument;
  /** Header flags: 1 = has audio, 2 = has trace, 4 = sanitized. */
  flags: number;
  /** Asset bytes keyed by the 16-hex asset hash (`dcast://a/<hash>`). */
  assets: Map<string, Uint8Array>;
}

// ---------------------------------------------------------------------------
// inspect / search / diff
// ---------------------------------------------------------------------------

export interface Locator { role: string; name: string; label?: string; text?: string; testId?: string; css: string; }
export interface ClickSummary { t_ms: number; node_id: number | null; selector: string | null; label: string | null; x: number; y: number; loc?: Locator; }
export interface ConsoleErrorSummary { t_ms: number; text: string; }
export interface NetSummary { t_ms: number; method: string; url: string; status: number; dur_ms: number; }
export interface SizeStats { events: number; keyframes: number; assets: number; total_asset_bytes: number; audio_tracks: number; }

/** `domcast inspect --json` (level 1). */
export interface InspectSummary {
  title: string;
  url: string;
  generator: string;
  duration_ms: number;
  viewport: Viewport;
  color_scheme: ColorScheme;
  pages: PageEntry[];
  clicks: ClickSummary[];
  console_errors: ConsoleErrorSummary[];
  failed_network: NetSummary[];
  markers: MarkerEntry[];
  stats: SizeStats;
}

/** `domcast inspect --at --json` (level 2/3). */
export interface InspectAtResult {
  t_ms: number;
  url: string;
  title: string;
  viewport: Viewport;
  /** Semantic tree (Playwright-style) or raw HTML with `raw: true`. */
  content: string;
  truncated: boolean;
}

export interface InspectOptions {
  /** Without `at`: summary (optionally `fields`). With `at`: the DOM at that time. */
  at?: number;
  /** `--fields`: comma-separated `meta,pages,clicks,errors,network,markers,stats`. */
  fields?: string;
  /** `--selector`: narrow `at` to a CSS selector. Rejects with `SELECTOR_NOT_FOUND` if nothing matches. */
  selector?: string;
  /** `--around`: narrow `at` to a node id. */
  around?: number;
  /** `--depth` (default 6). */
  depth?: number;
  /** `--max-chars` (default 8000). */
  maxChars?: number;
  /** `--raw-html`. */
  raw?: boolean;
}

export interface SearchHit { t_ms: number; node_id: number; snippet: string; }

export interface InputState { id: number; val?: string; chk?: boolean; sel?: number; }
export interface TimelineDiff {
  t1_ms: number;
  t2_ms: number;
  url_before: string;
  url_after: string;
  title_before: string;
  title_after: string;
  dom_removed: string[];
  dom_added: string[];
  input_changes: { node_id: number; before: InputState | null; after: InputState | null }[];
  network_calls: NetSummary[];
}

// ---------------------------------------------------------------------------
// patch / PII
// ---------------------------------------------------------------------------

/** Text matcher: a literal, `re:/pattern/[i]`, or `"preset:pii"` (emails, JWTs, API keys, cards). */
export type Match = string;
export type Range = [start: number, end: number];

export type PatchOp =
  | { op: "replace"; match: Match; with: string; selector?: string; range?: Range }
  | { op: "redact"; selector?: string; match?: Match; placeholder?: string; blur?: boolean; blur_class?: string; range?: Range }
  | { op: "remove"; selector: string; range?: Range }
  | { op: "set"; selector: string; attr: string; value?: string | null; range?: Range };

/** The `patches.json` format of `domcast patch --spec`. */
export interface PatchSpec { ops: PatchOp[]; }

export interface PatchReport { op_matches: number[]; total_matches: number; applied: boolean; }

export interface PiiFinding {
  /** `partial`: a field a redaction covered at some moments and not at this one. */
  kind: "email" | "jwt" | "api_key" | "credit_card" | "partial";
  location: string;
  t_ms: number;
  node_id: number | null;
  preview: string;
}

/** An operation's output archive plus the report the CLI prints for it. */
export interface Output<R> { bytes: Uint8Array; report: R; }

// ---------------------------------------------------------------------------
// edit / concat / verify
// ---------------------------------------------------------------------------

export interface EditOptions {
  /** `--trim start..end`: keep only this window. */
  trim?: Range;
  /** `--cut start..end` (repeatable): remove these windows. */
  cuts?: Range[];
  /** `--compress-idle`: pauses longer than this (ms) shrink to min(threshold/3, 500ms). */
  compressIdle?: number;
  /** `--speed 1.5x`. */
  speed?: number;
  /** `--speed start..end=factor` (repeatable). */
  speedRanges?: [start: number, end: number, factor: number][];
}

export interface EditReport { duration_ms: number; }
export interface ConcatReport { inputs: number; duration_ms: number; pages: number; }
export interface InvariantViolation { code: string; message: string; }
/** `domcast verify --json` without `--browser`. `warnings` never affect `ok` (e.g. `DOM_DEPTH_CLIPPED`: parts of the page deeper than the format's limit were left out). */
export interface VerifyReport { ok: boolean; sanitized: boolean; violations: InvariantViolation[]; warnings: InvariantViolation[]; }

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

/**
 * Loads the core wasm module. Called automatically on first use; call it yourself to load
 * early, or (browser build) to pass where `core_bg.wasm` lives: a URL, Response, bytes,
 * or a compiled WebAssembly.Module.
 */
export function init(source?: string | URL | Response | BufferSource | WebAssembly.Module): Promise<unknown>;

/** Decodes an archive into its document, header flags and asset bytes. */
export function decode(bytes: Bytes): Promise<Decoded>;
/**
 * Encodes a document plus asset bytes into `.dcast` bytes. `doc.assets` is the asset table;
 * offsets/lengths are recomputed. `encode(decode(x))` reproduces `x` byte for byte
 * (with `timeline: "json"` for a file stored that way: what domcast wrote before 1.1, and what
 * players and tools before 1.1 can read).
 */
export function encode(
  doc: DcastDocument,
  assets?: Map<string, Bytes> | Record<string, Bytes>,
  options?: { flags?: number; timeline?: "structured" | "json" },
): Promise<Uint8Array>;

/** `domcast inspect`. */
export function inspect(bytes: Bytes, options: InspectOptions & { at: number }): Promise<InspectAtResult>;
export function inspect(bytes: Bytes, options: InspectOptions & { fields: string; at?: undefined }): Promise<Partial<InspectSummary>>;
export function inspect(bytes: Bytes, options?: InspectOptions): Promise<InspectSummary>;
/** `domcast inspect --search`: case-insensitive text search across the whole timeline. */
export function search(bytes: Bytes, query: string): Promise<SearchHit[]>;
/** `domcast inspect --diff from..to`: semantic diff between two times in one recording. */
export function diff(bytes: Bytes, range: { from: number; to: number }): Promise<TimelineDiff>;

/** `domcast patch --spec` (an array is shorthand for `{ ops }`). `dryRun` returns empty bytes. */
export function patch(bytes: Bytes, rules: PatchSpec | PatchOp[], options?: { dryRun?: boolean }): Promise<Output<PatchReport>>;
/** Redacts every email, JWT, API key and card number with `[REDACTED]` (`{ op: "redact", match: "preset:pii" }`). */
export function redactPii(bytes: Bytes): Promise<Output<PatchReport>>;
/** Residual PII (what `patch --verify-no-pii` gates on). */
export function verifyNoPii(bytes: Bytes): Promise<{ ok: boolean; findings: PiiFinding[] }>;

/** `domcast edit` with any combination of operations (applied as the CLI applies them). */
export function edit(bytes: Bytes, options: EditOptions): Promise<Output<EditReport>>;
/** `domcast edit --trim start..end`. */
export function trim(bytes: Bytes, range: { start: number; end: number }): Promise<Output<EditReport>>;
/** `domcast edit --cut start..end` (one range or several). */
export function cut(bytes: Bytes, ranges: { start: number; end: number } | { start: number; end: number }[]): Promise<Output<EditReport>>;
/** `domcast edit --speed 2x` (a number) or `--speed start..end=2x`. */
export function speed(bytes: Bytes, spec: number | { factor: number; start?: number; end?: number }): Promise<Output<EditReport>>;
/** `domcast edit --compress-idle threshold`. */
export function compressIdle(bytes: Bytes, options: { threshold: number }): Promise<Output<EditReport>>;
/** `domcast concat`: joins recordings in order into one timeline. */
export function concat(inputs: Bytes[]): Promise<Output<ConcatReport>>;
/** `domcast verify` (structural invariants + sanitized flag; no browser replay). */
export function verify(bytes: Bytes): Promise<VerifyReport>;
