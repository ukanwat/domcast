/**
 * A CDP connection to one page. `sessionId` null is the page itself; other ids are child
 * sessions the engine auto-attaches (out-of-process iframes).
 */
export interface CdpTransport {
  /** Resolves to the CDP `result`; rejects with `{ code, message }` for CDP errors, or an Error
   * with `disconnected: true` / `timeout: true`. */
  send(sessionId: string | null, method: string, params: object): Promise<object>;
  /** Delivers every CDP event of the page and its child sessions, in order. Returns an unsubscribe. */
  subscribe(listener: (method: string, params: object, sessionId?: string) => void): () => void;
}

export interface RecordOptions {
  /** Navigate the page here after setup; omitted records the page as it is. */
  url?: string;
  /** Override viewport/DPR/color scheme (default false: keep the tab as it is, measure it). */
  emulate?: boolean;
  viewportWidth?: number;
  viewportHeight?: number;
  dpr?: number;
  colorScheme?: "light" | "dark";
  /** Console and network trace events. */
  trace?: boolean;
  keyframeIntervalMs?: number;
  canvasFps?: number;
  /** Answer the page's JS dialogs (alert/beforeunload accepted, confirm/prompt dismissed). Off by
   *  default: whoever drives the page answers them, and reads wait while one is open. */
  answerDialogs?: boolean;
}

/** The page's open JS dialog, as the recording knows it. */
export interface JsDialog {
  type: "alert" | "confirm" | "prompt" | "beforeunload";
  message: string;
  default?: string;
  url?: string;
}

/** Element and word counts of a page state (as the real-site fidelity harness counts them). */
export interface Metrics {
  elements: number;
  words: number;
  tags: Record<string, number>;
  /** SHA-256 of the sorted word multiset. */
  wordsDigest: string;
}

export interface SelfCheck {
  ok: boolean;
  expected_nodes: number;
  replayed_nodes: number;
  structure_match: boolean;
  text_match: boolean;
  corrected: boolean;
}

export interface StopReport {
  /** Replay of the recorded stream vs. the engine's final state read. */
  selfCheck: SelfCheck | null;
  reads: Record<string, number>;
  /** References the browser never loaded (stripped). */
  unresolved: string[];
  /** Metrics of the engine's final state read. */
  final: Metrics | null;
}

export interface Recording {
  /** Whether the first keyframe was captured during start. */
  keyframe: boolean;
  /** Adds a marker; resolves to its timeline time (ms). */
  mark(name: string, opts?: { label?: string; selector?: string; data?: unknown }): Promise<number>;
  /** `dialog`: the page's open JS dialog (reads hold while one is open; stop never waits on it). */
  status(): Promise<{ keyframe: boolean; reads: Record<string, number>; dialog: JsDialog | null }>;
  /** Final state read, self-check, packing: the finished `.dcast` bytes. */
  stop(): Promise<{ bytes: Uint8Array; report: StopReport }>;
}

/** Starts recording the transport's page with the domcast CDP engine. */
export function record(transport: CdpTransport, options?: RecordOptions): Promise<Recording>;
/** Metrics of a `.dcast` recording's end state (what a player shows at the last instant). */
export function recordingMetrics(bytes: Uint8Array | ArrayBuffer): Promise<Metrics>;
/** Loads the wasm module (automatic on first call). Web builds accept a URL/bytes/Module. */
export function init(source?: unknown): Promise<unknown>;
