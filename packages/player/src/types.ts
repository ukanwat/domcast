/**
 * `.dcast` v1 Wire Format & `@domcast/player` Public TypeScript Types.
 * Strictly aligned with SCHEMA.md and CLI-AND-API.md.
 */

export interface DcastViewport {
  w: number;
  h: number;
  dpr: number;
}

export interface DcastPageEntry {
  t: number;
  url: string;
  title: string;
  epoch: number;
}

export interface DcastMarkerMeta {
  t: number;
  name: string;
  label?: string;
  targetId?: number;
  data?: unknown;
}

export interface DcastMeta {
  createdAt: string;
  generator: string;
  title: string;
  url: string;
  viewport: DcastViewport;
  colorScheme: "light" | "dark";
  durationMs: number;
  pages: DcastPageEntry[];
  markers?: DcastMarkerMeta[];
}

export interface AssetEntry {
  off: number;
  len: number;
  mime: string;
  origUrl?: string;
  /** Content encoding of the stored bytes (absent: identity). */
  enc?: "gzip";
}

export interface AudioTrack {
  id: string;
  asset: string;
  startMs: number;
  offsetMs?: number;
  /** How long it plays on the timeline (absent: to the end of its sound), and its playback rate (default 1). */
  durMs?: number;
  rate?: number;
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
  vp: DcastViewport;
  colorScheme?: "light" | "dark";
  scroll: [number, number];
  sheets: StyleSheetRecord[];
  adoptedSheets?: number[];
  tree: DomNode;
  inputs?: InputState[];
  topLayer?: TopLayerState[];
  /** Vertical scrollbar width (CSS px) in the recorded layout; 0 = overlay or hidden. */
  scrollbar?: number;
  /** Box size `[id, w, h]` (CSS px, border box) of each `content-visibility: auto` element, as laid out live. */
  sizes?: [number, number, number][];
  /** CSS animations/transitions `[id, name, start, rate]` (rate 0: paused, `start` = its current time). */
  anims?: [number, string, number, number][];
  /** CSS transitions running (see `Transition`). */
  trans?: Transition[];
  /** Computed box styles of each `<video>`: `[id, "prop:value;..."]`. */
  vstyle?: [number, string][];
  /** The recorded browser's platform fonts: `@font-face` rules (SCHEMA.md §3.3). */
  fonts?: string;
  /** The web font families the recorded browser loaded (what `verify` checks a replay for). */
  webfonts?: string[];
  /** The recorded browser's scrollbars, for every scroller (SCHEMA.md). */
  scrollbars?: "hidden" | "overlay" | { gutter: number };
}

export interface KfPayload {
  epoch: number;
  frame: FrameSnapshot;
}

export interface MutAdd {
  p: number;
  prev?: number | null;
  n: DomNode;
}

export interface MutPayload {
  epoch: number;
  add?: MutAdd[];
  rem?: number[];
  txt?: Array<[number, string]>;
  attr?: Array<[number, string, string | null]>;
  top?: TopLayerState[];
  /** Changed `sizes`: `[id, [w, h]]`, or `[id, null]` when no longer recorded. */
  size?: [number, [number, number] | null][];
  /** Changed `anims`: `[id, name, [start, rate]]`, or `[id, name, null]` once it no longer runs. */
  anim?: [number, string, [number, number] | null][];
  /** Transitions that started. */
  tr?: Transition[];
  /** Changed `vstyle` entries. */
  vstyle?: [number, string][];
  /** The frame's `fonts`, restated whole. */
  fonts?: string;
  /** Nested frames' `fonts`, by `#f` node. */
  frameFonts?: [number, string][];
  /** The frame's `webfonts`, restated whole. */
  webfonts?: string[];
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
  /** The focused element matches `:focus-visible`. */
  fv?: boolean;
  tx?: number;
  ty?: number;
  loc?: unknown;
}

export interface SelPayload {
  epoch: number;
  aId: number;
  aOff: number;
  fId: number;
  fOff: number;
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
  /** Content box `[w, h]` in CSS px (key frames). */
  box?: [number, number];
  a?: string;
  key?: boolean;
  codec?: string;
  drm?: boolean;
  /** A video playing its own sound: its frames show on the sound's clock (`aud`). */
  snd?: boolean;
}

/** A run of the page's sound (`d` ms from `t`): asset `a` holds `f`-ms packets, each prefixed with its u16 LE length. */
export interface AudPayload {
  a: string;
  codec: string;
  sr: number;
  ch: number;
  d: number;
  f: number;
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
  | [number, "vp", DcastViewport]
  | [number, "can", CanPayload]
  | [number, "tile", TilePayload]
  | [number, "media", MediaPayload]
  | [number, "aud", AudPayload]
  | [number, "nav", NavPayload]
  | [number, "log", LogPayload]
  | [number, "net", NetPayload]
  | [number, "mark", MarkPayload];

export interface DcastDocument {
  v: 1;
  meta: DcastMeta;
  assets: Record<string, AssetEntry>;
  audio?: AudioTrack[];
  events: DcastEvent[];
  annotations?: DcastAnnotation[];
}

/** Data-only timeline annotation (SCHEMA.md §2). The player exposes it, never paints it. */
export interface DcastAnnotation {
  id: string;
  t: number;
  dur?: number;
  kind: "note" | "chapter" | "callout" | (string & {});
  text: string;
  /** Node id in the epoch active at `t` and/or a CSS selector. */
  target?: { id?: number; sel?: string };
  meta?: unknown;
}

export interface DecodedDcast {
  doc: DcastDocument;
  flags: number;
  assetUrls: Map<string, string>;
  /** Text of the `text/css` assets (stylesheet text), by hash. */
  cssTexts?: Map<string, string>;
  dispose: () => void;
}

export type PlayerSource =
  | string
  | URL
  | ArrayBuffer
  | Uint8Array
  | Blob
  | DcastDocument;

export type FitMode = "contain" | "cover" | "none";

export interface PlayerOptions {
  src: PlayerSource;
  fit?: FitMode;
  copyMode?: boolean;
  syncAnimations?: boolean;
  autoplay?: boolean;
  loop?: boolean;
  rate?: number;
  muted?: boolean;
  /** Inflate cap for the file's JSON section (default 512 MiB; it is also capped at 64× its compressed size). */
  maxJsonBytes?: number;
  /** Rewrites the decoded document before anything renders (e.g. `retarget()` from
   *  `@domcast/player/extras`). Must return a valid document; the original is not reused. */
  transform?: (doc: DcastDocument) => DcastDocument;
  /** URL of `media.min.js` (pixel tiles + synced media), loaded only for recordings that need it. Default: next to the player script. */
  mediaModule?: string;
  /** Live control: the viewer's own pointer drives hover/active, cursor shape and selection in
   *  the replica, and recorded hover/active/selection are not applied (set by
   *  `@domcast/player/live`; files replay the recorded states). */
  localPointer?: boolean;
  /** Records writes that use assets not here yet (`@domcast/player/live`: a stream's assets
   *  may land after the state that uses them). */
  tracker?: AssetTracker;
}

/** Writes that use assets not here yet are recorded and done again when the assets land. */
export interface AssetTracker {
  /** Runs `write` (which applies `target`'s recorded value). If it used assets not here yet,
   *  `again` runs when they land (for a stylesheet `sheet` with rules edited since, or no
   *  `again`: its rules that use them are swapped in place). A target waits for its latest
   *  write only. */
  track(target: object, write: () => void, again?: () => void, sheet?: object): void;
  /** The running write uses an asset that is not here (`text`: a stylesheet's text). */
  miss(hash: string, text?: boolean): void;
  /** Rules of `sheet` were inserted or deleted. */
  edited(sheet: object): void;
  /** A stable target for an element's attribute. */
  key(el: Element, name: string): object;
  /** A new document: forget every write. */
  reset(): void;
  /** The layout of a page's documents (it and its frames) waits for bytes still on the way
   *  (stylesheet texts, fonts). */
  holds(docs: Document[]): boolean;
}

export interface ScreenBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface RectResult extends ScreenBox {
  visible: boolean;
  screen: ScreenBox;
}

export interface CursorState {
  x: number;
  y: number;
  screen: { x: number; y: number };
  down: boolean;
  clicking: boolean;
  targetId?: number;
  selector?: string;
  label?: string;
}

export interface FrameContext {
  ms: number;
  doc: Document;
  byId: (id: number) => Node | null;
  query: (sel: string) => Element | null;
  rect: (selOrId: string | number) => RectResult | null;
  cursor: () => CursorState;
}

export interface SearchHit {
  ms: number;
  nodeId: number;
  snippet: string;
  rect: RectResult | null;
}

export interface ClickEvent {
  ms: number;
  nodeId?: number;
  selector?: string;
  label?: string;
  x: number;
  y: number;
  rect: RectResult | null;
}

export interface NavigateEvent {
  ms: number;
  url: string;
  title: string;
  kind?: "load" | "spa";
}

export interface MarkerEvent {
  ms: number;
  name: string;
  label?: string;
  targetId?: number;
  selector?: string;
  data?: unknown;
}

export interface ConsoleEvent {
  ms: number;
  level: "log" | "info" | "warn" | "error";
  text: string;
}

export interface NetworkEvent {
  ms: number;
  method: string;
  url: string;
  status: number;
  durMs: number;
  reqBytes?: number;
  resBytes?: number;
}

export interface StateEvent {
  playing: boolean;
  ms: number;
  rate: number;
  copyMode: boolean;
}

export interface TimeEvent {
  ms: number;
  durationMs: number;
  /** Set when playback (not a seek) moved time continuously from `from` to `ms`. */
  from?: number;
}

/** A recorded link was clicked in the replay. Replays never navigate; the embedder decides. */
export interface LinkEvent {
  ms: number;
  href: string;
  nodeId?: number;
}

export interface PlayerEventMap {
  click: ClickEvent;
  link: LinkEvent;
  navigate: NavigateEvent;
  marker: MarkerEvent;
  console: ConsoleEvent;
  network: NetworkEvent;
  state: StateEvent;
  time: TimeEvent;
}

export interface PlayerMeta {
  durationMs: number;
  viewport: DcastViewport;
  colorScheme: "light" | "dark";
  title: string;
  url: string;
  pages: DcastPageEntry[];
  clicks: Array<{
    ms: number;
    nodeId?: number;
    selector?: string;
    label?: string;
    x: number;
    y: number;
  }>;
  markers: Array<{
    ms: number;
    name: string;
    label?: string;
    targetId?: number;
    data?: unknown;
  }>;
  hasAudio: boolean;
}

export interface DomcastPlayer {
  /** Shows time `ms`. Resolves once that frame is complete (pixels, videos and images shown,
   *  fonts loaded); rejects with an Error whose `nodes` lists the elements that can't be shown. */
  seek(ms: number): Promise<void>;
  play(): void;
  pause(): void;
  /** Plays to time `ms`. Resolves and rejects as seek() does; pause() ends it early. */
  playUntil(ms: number): Promise<void>;
  setRate(rate: number): void;
  rect(selOrNodeId: string | number): RectResult | null;
  cursor(): CursorState;
  /** The replica node for a recorded node id, and back (current frame). */
  node(id: number): Node | null;
  nodeId(node: Node): number | null;
  injectCSS(css: string): () => void;
  onFrame(fn: (ms: number, ctx: FrameContext) => void): () => void;
  setCopyMode(enabled: boolean): void;
  search(query: string): SearchHit[];
  on<K extends keyof PlayerEventMap>(
    event: K,
    fn: (payload: PlayerEventMap[K]) => void,
  ): () => void;
  meta(): PlayerMeta;
  /** The decoded (and transformed) document being played. Treat as read-only. */
  doc(): DcastDocument;
  destroy(): void;
}

/** A CSS transition as the engine ran it: element, Web Animations property name, start (recording
 *  ms), duration, delay, timing function, and the computed from/to values. */
export interface Transition {
  id: number;
  p: string;
  t: number;
  d: number;
  delay?: number;
  e?: string;
  from: string;
  to: string;
  /** The stretch of the timeline `[from, to)` this record is for (absent: all of the transition). */
  span?: [number, number];
}
