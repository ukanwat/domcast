/**
 * .dcast v1 Wire Format Types & @domcast/capture Public Interfaces
 * Matches SCHEMA.md as the single source of truth.
 */

export interface DcastDocument {
  v: 1;
  meta: DcastMeta;
  /** Asset table keyed by 16-hex-char lowercase SHA-256 prefix (or full 64-hex). */
  assets: Record<string, AssetEntry>;
  /** Optional audio tracks referencing keys in `assets`. */
  audio?: AudioTrack[];
  /** Monotonically non-decreasing events sorted by timestamp `t` (ms from 0). */
  events: DcastEvent[];
}

export interface DcastMeta {
  createdAt: string;
  generator: string;
  title: string;
  url: string;
  viewport: { w: number; h: number; dpr: number };
  colorScheme: "light" | "dark";
  durationMs: number;
  pages: Array<{ t: number; url: string; title: string; epoch: number }>;
  markers?: Array<{
    t: number;
    name: string;
    label?: string;
    targetId?: number;
    data?: unknown;
  }>;
}

export interface AssetEntry {
  off: number;
  len: number;
  mime: string;
  origUrl?: string;
}

export interface AudioTrack {
  id: string;
  asset: string;
  startMs: number;
  offsetMs?: number;
  gain?: number;
  kind: "mic" | "tab" | "narration";
}

export type DomNode =
  | [id: number, tag: "#d", name: string]
  | [id: number, tag: "#t", text: string]
  | [id: number, tag: "#c", text: string]
  | [id: number, tag: "#s", mode: "open" | "closed", sheets?: number[], children?: DomNode[]]
  | [id: number, tag: "#f", frame: FrameSnapshot]
  | [
      id: number,
      tag: string,
      attrs?: Record<string, string>,
      children?: DomNode[],
      ns?: "svg" | "math",
    ];

export interface StyleSheetRecord {
  id: number;
  css: string;
  media?: string;
  disabled?: boolean;
  adopted?: boolean;
}

export interface InputState {
  id: number;
  val?: string;
  chk?: boolean;
  sel?: number;
}

export interface TopLayerState {
  id: number;
  kind: "dialog-modal" | "popover";
}

export interface FrameSnapshot {
  url: string;
  title: string;
  vp: { w: number; h: number; dpr: number };
  colorScheme?: "light" | "dark";
  scroll: [number, number];
  sheets: StyleSheetRecord[];
  adoptedSheets?: number[];
  tree: DomNode;
  inputs?: InputState[];
  topLayer?: TopLayerState[];
}

export interface KfPayload {
  epoch: number;
  frame: FrameSnapshot;
}

export interface MutAddEntry {
  p: number;
  prev?: number | null;
  n: DomNode;
}

export interface MutPayload {
  epoch: number;
  add?: MutAddEntry[];
  rem?: number[];
  txt?: Array<[number, string]>;
  attr?: Array<[number, string, string | null]>;
  top?: TopLayerState[];
}

export interface CssPayload {
  epoch: number;
  op: "add" | "replace" | "insert" | "delete" | "adopted";
  sheetId?: number;
  css?: string;
  idx?: number;
  rule?: string;
  ownerId?: number;
  sheetIds?: number[];
}

export interface InpPayload {
  epoch: number;
  id: number;
  val?: string;
  chk?: boolean;
  sel?: number;
}

export interface ScrPayload {
  epoch: number;
  id: number;
  x: number;
  y: number;
}

export interface PtrPayload {
  epoch: number;
  k: "m" | "d" | "u" | "c";
  x: number;
  y: number;
  id?: number;
  sel?: string;
  label?: string;
  hover?: number[];
  focus?: number;
}

export interface SelPayload {
  epoch: number;
  aId: number;
  aOff: number;
  fId: number;
  fOff: number;
}

export interface VpPayload {
  w: number;
  h: number;
  dpr: number;
}

export interface CanPayload {
  epoch: number;
  id: number;
  asset: string;
  w: number;
  h: number;
}

/** One coded frame of an element's pixel tile track (asset `a`; `codec` on key frames is the WebCodecs codec string). */
export interface TilePayload {
  epoch: number;
  id: number;
  w: number;
  h: number;
  box?: [number, number];
  a?: string;
  key?: boolean;
  codec?: string;
  drm?: boolean;
}

/** Full playback state of a media element whose bytes are packed; `k` is the reason. */
export interface MediaPayload {
  epoch: number;
  id: number;
  k: "play" | "pause" | "seeked" | "rate" | "vol" | "ended" | "time";
  ct: number;
  p: boolean;
  r?: number;
  vol?: number;
  muted?: boolean;
}

export interface NavPayload {
  epoch: number;
  url: string;
  title: string;
  kind: "load" | "spa";
}

export interface LogPayload {
  lvl: "log" | "info" | "warn" | "error";
  text: string;
}

export interface NetPayload {
  method: string;
  url: string;
  status: number;
  durMs: number;
  reqBytes?: number;
  resBytes?: number;
  reqBody?: string;
  resBody?: string;
}

export interface MarkPayload {
  name: string;
  label?: string;
  id?: number;
  sel?: string;
  data?: unknown;
}

export type DcastEvent =
  | [number, "kf", KfPayload]
  | [number, "mut", MutPayload]
  | [number, "css", CssPayload]
  | [number, "inp", InpPayload]
  | [number, "scr", ScrPayload]
  | [number, "ptr", PtrPayload]
  | [number, "sel", SelPayload]
  | [number, "vp", VpPayload]
  | [number, "can", CanPayload]
  | [number, "tile", TilePayload]
  | [number, "media", MediaPayload]
  | [number, "nav", NavPayload]
  | [number, "log", LogPayload]
  | [number, "net", NetPayload]
  | [number, "mark", MarkPayload];

export type AssetKind =
  | "img"
  | "blob-image"
  | "svg-use"
  | "svg-image"
  | "css-url"
  | "poster"
  | "source"
  | "canvas"
  | "video"
  | "link";

export interface AssetHint {
  url: string;
  kind: AssetKind;
  baseUrl?: string;
  mime?: string;
  bytes?: Uint8Array;
  dataUrl?: string;
  width?: number;
  height?: number;
}

/**
 * Callback invoked for discovered external assets, rasterized blob images,
 * and canvas/video snapshots. Returning a string rewrites the URL immediately
 * (e.g. to `dcast://a/<hash>`).
 */
export type AssetCallback = (asset: AssetHint) => string | void;

export interface SerializeOptions {
  /** Base URL for resolving relative references. Defaults to `doc.baseURI || doc.URL`. */
  baseUrl?: string;
  /** Include HTML comment nodes (`#c`). Defaults to false. */
  includeComments?: boolean;
  /** Augment :hover/:focus/:focus-visible/:active selectors with .dc-* classes. Defaults to true. */
  augmentPseudoStates?: boolean;
  /** Called for every external asset URL or rasterized blob/canvas asset. */
  onAsset?: AssetCallback;
  /** Cache for rasterized blob: image URLs so they are only rasterized once. */
  blobCache?: Map<string, string>;
  /** WeakSet of open <dialog> elements known to be modal (via showModal() hook). */
  modalDialogs?: WeakSet<Element>;
  /** WeakSet of [popover] elements known to be open (via showPopover() hook). */
  openPopovers?: WeakSet<Element>;
  /** Optional callback invoked when an open ShadowRoot is encountered during serialization. */
  onShadowRoot?: (root: ShadowRoot) => void;
  /** Optional sink collecting stylesheets discovered during subtree serialization (e.g. shadow adoptedStyleSheets). */
  outSheets?: StyleSheetRecord[];
}

export interface CaptureOptions {
  /** Retain only events within the last `rollingMs` ms (keeping the latest preceding `kf`). */
  rollingMs?: number;
  /** Enable console (`log`) and fetch/XHR (`net`) tracing with sensitive header stripping. */
  trace?: boolean;
  /** Emit a periodic keyframe every N ms. Defaults to 5000. */
  keyframeIntervalMs?: number;
  /** Emit a periodic keyframe every N mutations. Defaults to 500. */
  keyframeMutationThreshold?: number;
  /** Target FPS for canvas/video bitmap snapshots (0 disables). Defaults to 5. */
  canvasFps?: number;
  /** Include comment nodes in serialized DOM. Defaults to false. */
  includeComments?: boolean;
  /** Augment :hover/:focus/:focus-visible/:active selectors with .dc-* classes. Defaults to true. */
  augmentPseudoStates?: boolean;
  /** Called synchronously whenever an event is emitted. */
  onEvent?: (event: DcastEvent) => void;
  /** Called whenever an asset URL or binary/rasterized asset is discovered. */
  onAsset?: AssetCallback;
  /** Automatically bridge to window.__domcastEmit / window.__domcastAsset when present. Defaults to true. */
  bridge?: boolean;
  /** Target Document to record. Defaults to globalThis.document. */
  document?: Document;
  /** Target Window to observe. Defaults to document.defaultView || globalThis.window. */
  window?: Window & typeof globalThis;
  /** Starting epoch number. Defaults to 0. */
  epoch?: number;
}

export interface CaptureController {
  start(): void;
  stop(): void;
  mark(
    name: string,
    data?: unknown,
    opts?: { label?: string; id?: number; sel?: string }
  ): void;
  snapshot(): FrameSnapshot;
  flush(): void;
  getEvents(): DcastEvent[];
  exportJson(): DcastDocument;
  readonly isRecording: boolean;
}

export interface DomcastBridgeWindow extends Window {
  __domcastEmit?: (event: DcastEvent) => void;
  __domcastAsset?: (url: string, bytesOrHint: AssetHint | Uint8Array) => string | void;
}
