/**
 * Live Incremental Recorder for @domcast/capture.
 * - rAF-coalesced MutationObserver (Document + open ShadowRoots, move-safe)
 * - CSSStyleSheet.{insertRule,deleteRule,replace,replaceSync} & adoptedStyleSheets hooks
 * - Input, Scroll, Pointer (with selector/label/hover/focus), Selection, Viewport, SPA Nav
 * - Diff-skipped WebP canvas/video snapshots
 * - Optional --trace mode (console + fetch/XHR with Authorization/Cookie stripping)
 * - Periodic keyframes, rolling buffer, and CDP bridge (window.__domcastEmit / __domcastAsset)
 */

import { processCssText } from "./css.js";
import { NodeRegistry, SheetRegistry } from "./registry.js";
import {
  isForbiddenMeta,
  isForbiddenTag,
  isPasswordInput,
  resolveUrl,
  sanitizeAttribute,
  stripSensitiveHeaders,
} from "./sanitize.js";
import {
  buildSelector,
  getAccessibleLabel,
  getDeepActiveElementId,
  getHoverChainIds,
} from "./selector.js";
import {
  collectTopLayer,
  dataUrlToBytes,
  getColorScheme,
  getViewport,
  rasterizeBlobImage,
  readInputState,
  serializeFrame,
  serializeNode,
  serializeStyleSheet,
} from "./serialize.js";
import type {
  AssetCallback,
  AssetHint,
  CaptureController,
  CaptureOptions,
  DcastDocument,
  DcastEvent,
  DcastMeta,
  DomcastBridgeWindow,
  FrameSnapshot,
  MutAddEntry,
  MutPayload,
  PtrPayload,
  StyleSheetRecord,
  TopLayerState,
} from "./types.js";

const DEFAULT_KF_INTERVAL_MS = 5000;
const DEFAULT_KF_MUTATION_THRESHOLD = 500;
const DEFAULT_CANVAS_FPS = 5;
const GENERATOR_VERSION = "domcast/1.0.0";

const NODE_ELEMENT = 1;
const NODE_TEXT = 3;
const NODE_DOCUMENT_FRAGMENT = 11;

interface PendingBatch {
  addedNodes: Set<Node>;
  removedNodes: Set<Node>;
  textTargets: Set<Node>;
  attrTargets: Map<Element, Set<string>>;
}

function createEmptyBatch(): PendingBatch {
  return {
    addedNodes: new Set(),
    removedNodes: new Set(),
    textTargets: new Set(),
    attrTargets: new Map(),
  };
}

function hashBytesFast(data: Uint8ClampedArray): number {
  // FNV-1a 32-bit strided hash for fast unchanged-frame skipping
  let h = 0x811c9dc5;
  const len = data.length;
  const step = Math.max(4, (len >> 10) & ~3);
  for (let i = 0; i < len; i += step) {
    h ^= data[i]!;
    h = Math.imul(h, 0x01000193);
    h ^= data[i + 1] ?? 0;
    h = Math.imul(h, 0x01000193);
    h ^= data[i + 2] ?? 0;
    h = Math.imul(h, 0x01000193);
    h ^= data[i + 3] ?? 0;
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

function formatConsoleArgs(args: unknown[]): string {
  return args
    .map((a) => {
      if (typeof a === "string") return a;
      if (a instanceof Error) return a.stack || `${a.name}: ${a.message}`;
      if (a === undefined) return "undefined";
      if (a === null) return "null";
      if (typeof a === "object") {
        try {
          return JSON.stringify(a);
        } catch {
          return String(a);
        }
      }
      return String(a);
    })
    .join(" ")
    .slice(0, 4096);
}

function estimateBodyBytes(body: unknown): number | undefined {
  if (body == null) return undefined;
  if (typeof body === "string") {
    try {
      return new TextEncoder().encode(body).byteLength;
    } catch {
      return body.length;
    }
  }
  if (body instanceof ArrayBuffer) return body.byteLength;
  if (ArrayBuffer.isView(body)) return body.byteLength;
  if (typeof Blob !== "undefined" && body instanceof Blob) return body.size;
  return undefined;
}

function topLayerSignature(list: TopLayerState[]): string {
  if (list.length === 0) return "";
  return list.map((t) => `${t.id}:${t.kind}`).join(",");
}

export function createCapture(options: CaptureOptions = {}): CaptureController {
  const doc = options.document ?? globalThis.document;
  const win = (options.window ??
    doc?.defaultView ??
    (globalThis as unknown as Window & typeof globalThis)) as DomcastBridgeWindow &
    typeof globalThis;

  const useBridge = options.bridge !== false;
  const kfIntervalMs = options.keyframeIntervalMs ?? DEFAULT_KF_INTERVAL_MS;
  const kfMutThreshold =
    options.keyframeMutationThreshold ?? DEFAULT_KF_MUTATION_THRESHOLD;
  const canvasFps = options.canvasFps ?? DEFAULT_CANVAS_FPS;
  const includeComments = options.includeComments ?? false;
  const augmentPseudoStates = options.augmentPseudoStates ?? true;
  const rollingMs = options.rollingMs;
  const trace = options.trace ?? false;

  const nodeRegistry = new NodeRegistry();
  const sheetRegistry = new SheetRegistry();
  const blobCache = new Map<string, string>();
  const modalDialogs = new WeakSet<Element>();
  const openPopovers = new WeakSet<Element>();
  const observedRoots = new WeakSet<Node>();
  const trackedSheets = new Set<number>();
  const canvasHashes = new WeakMap<Element, number>();
  const canvasCounter = { n: 0 };

  let recording = false;
  let epoch = options.epoch ?? 0;
  let startTime = 0;
  let createdAt = new Date().toISOString();
  let lastKfTime = 0;
  let mutationsSinceKf = 0;
  let lastTopLayerSig = "";
  let inInternalEmit = false;

  let events: DcastEvent[] = [];
  let pages: Array<{ t: number; url: string; title: string; epoch: number }> = [];
  let markers: Array<{
    t: number;
    name: string;
    label?: string;
    targetId?: number;
    data?: unknown;
  }> = [];

  let pending = createEmptyBatch();
  let flushHandle: number | null = null;
  let flushUsesRaf = false;
  let kfTimer: ReturnType<typeof setInterval> | null = null;
  let canvasTimer: ReturnType<typeof setInterval> | null = null;
  let observer: MutationObserver | null = null;

  // rAF-throttled interaction state
  let pendingPtrMove: MouseEvent | PointerEvent | null = null;
  let ptrMoveHandle: number | null = null;
  let pendingScrolls = new Map<number, { x: number; y: number }>();
  let scrollHandle: number | null = null;
  let selHandle: number | null = null;
  let vpHandle: number | null = null;

  // Cleanup functions for restored hooks & event listeners
  const cleanups: Array<() => void> = [];

  const getBaseUrl = () => doc.baseURI || doc.URL || "";

  const nowMs = (): number => {
    const t = Math.round(Date.now() - startTime);
    return t < 0 ? 0 : t;
  };

  const handleAsset: AssetCallback = (hint: AssetHint) => {
    let replacement: string | void = undefined;
    if (options.onAsset) {
      replacement = options.onAsset(hint);
    }
    if (useBridge && typeof win.__domcastAsset === "function") {
      try {
        const bridgeRes = win.__domcastAsset(hint.url, hint);
        if (replacement === undefined && typeof bridgeRes === "string") {
          replacement = bridgeRes;
        }
      } catch {
        // Never break host page
      }
    }
    return replacement;
  };

  const pruneRollingBuffer = (currentT: number) => {
    if (rollingMs === undefined || rollingMs <= 0) return;
    const cutoff = currentT - rollingMs;
    if (cutoff <= 0) return;

    // Find the latest keyframe at or before cutoff so the buffer remains replayable
    let keepFrom = 0;
    for (let i = 0; i < events.length; i++) {
      const ev = events[i]!;
      if (ev[0] > cutoff) break;
      if (ev[1] === "kf") {
        keepFrom = i;
      }
    }
    if (keepFrom > 0) {
      events = events.slice(keepFrom);
    }
  };

  const emit = (event: DcastEvent) => {
    if (inInternalEmit) return;
    inInternalEmit = true;
    try {
      // Guarantee monotonically non-decreasing timestamps
      const last = events[events.length - 1];
      if (last && event[0] < last[0]) {
        event[0] = last[0];
      }

      events.push(event);
      pruneRollingBuffer(event[0]);

      if (options.onEvent) {
        options.onEvent(event);
      }
      if (useBridge && typeof win.__domcastEmit === "function") {
        win.__domcastEmit(event);
      }
    } finally {
      inInternalEmit = false;
    }
  };

  const isAttachedToObservedDocument = (node: Node): boolean => {
    let cur: Node | null = node;
    let guard = 0;
    while (cur && guard < 128) {
      if (cur === doc) return true;
      if (cur.parentNode) {
        cur = cur.parentNode;
      } else if (cur.nodeType === NODE_DOCUMENT_FRAGMENT && (cur as ShadowRoot).host) {
        cur = (cur as ShadowRoot).host;
      } else {
        return false;
      }
      guard++;
    }
    return false;
  };

  const observeShadowRoot = (sr: ShadowRoot) => {
    if (!observer || sr.mode !== "open" || observedRoots.has(sr)) return;
    observedRoots.add(sr);
    try {
      observer.observe(sr, {
        childList: true,
        attributes: true,
        characterData: true,
        subtree: true,
      });
    } catch {
      // ignore
    }

    // Track shadow adoptedStyleSheets
    const adopted = (sr as ShadowRoot & { adoptedStyleSheets?: CSSStyleSheet[] })
      .adoptedStyleSheets;
    if (adopted) {
      for (let i = 0; i < adopted.length; i++) {
        const s = adopted[i];
        if (s) trackedSheets.add(sheetRegistry.getOrCreate(s));
      }
    }
    if (sr.styleSheets) {
      for (let i = 0; i < sr.styleSheets.length; i++) {
        const s = sr.styleSheets[i];
        if (s) trackedSheets.add(sheetRegistry.getOrCreate(s));
      }
    }
  };

  const serializeCurrentFrame = (): FrameSnapshot => {
    const snap = serializeFrame(doc, nodeRegistry, sheetRegistry, {
      baseUrl: getBaseUrl(),
      includeComments,
      augmentPseudoStates,
      onAsset: handleAsset,
      blobCache,
      modalDialogs,
      openPopovers,
      onShadowRoot: observeShadowRoot,
    });
    for (const s of snap.sheets) {
      trackedSheets.add(s.id);
    }
    lastTopLayerSig = topLayerSignature(snap.topLayer ?? []);
    return snap;
  };

  const emitKeyframe = (t = nowMs()) => {
    const frame = serializeCurrentFrame();
    lastKfTime = t;
    mutationsSinceKf = 0;
    emit([t, "kf", { epoch, frame }]);
  };

  const shouldSkipSerializedNode = (node: Node): boolean => {
    if (node.nodeType === 8 && !includeComments) return true;
    if (node.nodeType === NODE_ELEMENT) {
      const el = node as Element;
      if (isForbiddenTag(el.localName)) return true;
      if (isForbiddenMeta(el)) return true;
    }
    return false;
  };

  const hasAncestorInSet = (node: Node, set: Set<Node>): boolean => {
    let cur: Node | null = node.parentNode;
    while (cur) {
      if (set.has(cur)) return true;
      if (cur.nodeType === NODE_DOCUMENT_FRAGMENT && (cur as ShadowRoot).host) {
        cur = (cur as ShadowRoot).host;
      } else {
        cur = cur.parentNode;
      }
    }
    return false;
  };

  const findPrevSiblingId = (node: Node): number | null => {
    let sib = node.previousSibling;
    while (sib) {
      if (!shouldSkipSerializedNode(sib)) {
        const id = nodeRegistry.getId(sib);
        if (id !== undefined) return id;
      }
      sib = sib.previousSibling;
    }
    return null;
  };

  const getSiblingIndex = (parent: Node, child: Node): number => {
    const list = parent.childNodes;
    for (let i = 0; i < list.length; i++) {
      if (list[i] === child) return i;
    }
    return -1;
  };

  const flushMutations = () => {
    if (flushHandle !== null) {
      if (flushUsesRaf && typeof win.cancelAnimationFrame === "function") {
        win.cancelAnimationFrame(flushHandle);
      } else {
        clearTimeout(flushHandle);
      }
      flushHandle = null;
    }

    const batch = pending;
    pending = createEmptyBatch();

    const hasWork =
      batch.addedNodes.size > 0 ||
      batch.removedNodes.size > 0 ||
      batch.textTargets.size > 0 ||
      batch.attrTargets.size > 0;
    if (!hasWork) return;

    const t = nowMs();

    // 1. Classify added nodes: keep only those still attached & not skipped & not inside another added node
    const candidateAdded = new Set<Node>();
    for (const node of batch.addedNodes) {
      if (shouldSkipSerializedNode(node)) continue;
      if (!isAttachedToObservedDocument(node)) continue;
      candidateAdded.add(node);
    }

    const topLevelAdded = new Set<Node>();
    for (const node of candidateAdded) {
      if (!hasAncestorInSet(node, candidateAdded)) {
        topLevelAdded.add(node);
      }
    }

    // 2. Build `rem` list BEFORE serializing `add`.
    //    - If a previously-known node was removed and is NOT attached (permanent removal),
    //      emit its ID in `rem` and forget it afterward.
    //    - If a previously-known node was removed AND IS attached (moved / reparented),
    //      emit its ID in `rem` so the player detaches it from its old parent,
    //      and DO NOT forget its ID (its `add` entry keeps the same ID!).
    const rem: number[] = [];
    const remSeen = new Set<number>();
    const idsToForget: number[] = [];

    for (const node of batch.removedNodes) {
      const id = nodeRegistry.getId(node);
      if (id === undefined || id === 0) continue;
      if (remSeen.has(id)) continue;
      remSeen.add(id);

      const stillAttached = isAttachedToObservedDocument(node);
      if (stillAttached) {
        // Moved node: must emit rem (detach old position) AND ensure it is re-added
        rem.push(id);
        if (!candidateAdded.has(node) && !hasAncestorInSet(node, candidateAdded)) {
          topLevelAdded.add(node);
        }
      } else {
        rem.push(id);
        idsToForget.push(id);
      }
    }

    // 3. Group `topLevelAdded` by parent and sort siblings in exact live DOM order
    //    so replay with `rem` first then `add` in order produces the exact tree!
    const grouped = new Map<Node, Node[]>();
    for (const node of topLevelAdded) {
      const parent = node.parentNode;
      if (!parent) continue;
      if (nodeRegistry.getId(parent) === undefined) continue;
      let list = grouped.get(parent);
      if (!list) {
        list = [];
        grouped.set(parent, list);
      }
      list.push(node);
    }

    const newlyDiscoveredSheets: StyleSheetRecord[] = [];
    const add: MutAddEntry[] = [];

    for (const [parent, children] of grouped) {
      const parentId = nodeRegistry.getId(parent);
      if (parentId === undefined) continue;

      children.sort(
        (a, b) => getSiblingIndex(parent, a) - getSiblingIndex(parent, b)
      );

      // Assign IDs for this parent's added siblings BEFORE computing `prev`
      // so consecutive newly-added siblings link correctly via `prev`.
      for (const child of children) {
        nodeRegistry.getOrCreate(child);
      }

      for (const child of children) {
        const prev = findPrevSiblingId(child);
        const serialized = serializeNode(child, nodeRegistry, sheetRegistry, {
          baseUrl: getBaseUrl(),
          includeComments,
          augmentPseudoStates,
          onAsset: handleAsset,
          blobCache,
          modalDialogs,
          openPopovers,
          onShadowRoot: observeShadowRoot,
          outSheets: newlyDiscoveredSheets,
        });
        if (serialized) {
          add.push({ p: parentId, prev, n: serialized });
        }
      }
    }

    // 4. Emit any newly discovered sheets (e.g. shadow adoptedStyleSheets) BEFORE `mut`
    for (const sheetRec of newlyDiscoveredSheets) {
      if (!trackedSheets.has(sheetRec.id)) {
        trackedSheets.add(sheetRec.id);
        emit([
          t,
          "css",
          { epoch, op: "add", sheetId: sheetRec.id, css: sheetRec.css },
        ]);
      }
    }

    // 5. Build `txt` updates (skipping nodes inside newly serialized subtrees)
    const txt: Array<[number, string]> = [];
    const txtSeen = new Set<number>();
    for (const node of batch.textTargets) {
      if (node.nodeType !== NODE_TEXT) continue;
      if (candidateAdded.has(node) || hasAncestorInSet(node, candidateAdded)) {
        continue;
      }
      if (!isAttachedToObservedDocument(node)) continue;
      const id = nodeRegistry.getId(node);
      if (id === undefined || txtSeen.has(id)) continue;
      txtSeen.add(id);
      txt.push([id, node.nodeValue ?? ""]);
    }

    // 6. Build `attr` updates (sanitized, password-masked, URL-resolved)
    const attr: Array<[number, string, string | null]> = [];
    for (const [el, attrNames] of batch.attrTargets) {
      if (shouldSkipSerializedNode(el)) continue;
      if (candidateAdded.has(el) || hasAncestorInSet(el, candidateAdded)) {
        continue;
      }
      if (!isAttachedToObservedDocument(el)) continue;
      const id = nodeRegistry.getId(el);
      if (id === undefined) continue;

      const tag = el.localName.toLowerCase();
      const isPwd = isPasswordInput(el);
      let switchedToPassword = false;

      for (const attrName of attrNames) {
        const lowerAttr = attrName.toLowerCase();
        const rawVal = el.getAttribute(attrName);
        if (rawVal === null) {
          attr.push([id, attrName, null]);
          continue;
        }

        const sanitized = sanitizeAttribute(tag, attrName, rawVal, {
          isPassword: isPwd,
        });
        if (sanitized === null) {
          attr.push([id, attrName, null]);
          continue;
        }

        let finalVal = sanitized;
        if (lowerAttr === "style") {
          finalVal = processCssText(sanitized, getBaseUrl(), {
            onAsset: handleAsset,
            augmentPseudoStates: false,
          });
        } else if (tag === "img" && lowerAttr === "src") {
          const img = el as HTMLImageElement;
          const activeSrc = img.currentSrc || sanitized;
          const resolved = resolveUrl(activeSrc, getBaseUrl());
          if (resolved.startsWith("blob:")) {
            const raster = rasterizeBlobImage(img, doc, blobCache);
            const replaced = handleAsset({
              url: resolved,
              kind: "blob-image",
              baseUrl: getBaseUrl(),
              mime: raster?.mime,
              bytes: raster?.bytes,
              dataUrl: raster?.dataUrl,
            });
            finalVal =
              typeof replaced === "string"
                ? replaced
                : raster?.dataUrl ?? resolved;
          } else if (!resolved.toLowerCase().startsWith("data:")) {
            const replaced = handleAsset({
              url: resolved,
              kind: "img",
              baseUrl: getBaseUrl(),
            });
            finalVal = typeof replaced === "string" ? replaced : resolved;
          }
        } else if (tag === "input" && lowerAttr === "type" && isPwd) {
          switchedToPassword = true;
        }

        attr.push([id, attrName, finalVal]);
      }

      if (switchedToPassword) {
        attr.push([id, "value", "••••"]);
      }
    }

    // 7. Forget permanently removed node IDs
    for (const id of idsToForget) {
      nodeRegistry.forgetId(id);
    }

    // 8. Check Top-Layer delta
    const currentTop = collectTopLayer(doc, nodeRegistry, {
      modalDialogs,
      openPopovers,
    });
    const currentTopSig = topLayerSignature(currentTop);
    const topChanged = currentTopSig !== lastTopLayerSig;
    if (topChanged) {
      lastTopLayerSig = currentTopSig;
    }

    if (
      rem.length === 0 &&
      add.length === 0 &&
      txt.length === 0 &&
      attr.length === 0 &&
      !topChanged
    ) {
      return;
    }

    const payload: MutPayload = { epoch };
    if (add.length > 0) payload.add = add;
    if (rem.length > 0) payload.rem = rem;
    if (txt.length > 0) payload.txt = txt;
    if (attr.length > 0) payload.attr = attr;
    if (topChanged) payload.top = currentTop;

    emit([t, "mut", payload]);

    // Track mutation count for periodic keyframe threshold
    const count = add.length + rem.length + txt.length + attr.length;
    mutationsSinceKf += count;
    if (
      (kfMutThreshold > 0 && mutationsSinceKf >= kfMutThreshold) ||
      (kfIntervalMs > 0 && t - lastKfTime >= kfIntervalMs)
    ) {
      emitKeyframe(t);
    }
  };

  const scheduleFlush = () => {
    if (flushHandle !== null) return;
    if (typeof win.requestAnimationFrame === "function") {
      flushUsesRaf = true;
      flushHandle = win.requestAnimationFrame(() => {
        flushHandle = null;
        flushMutations();
      });
    } else {
      flushUsesRaf = false;
      flushHandle = win.setTimeout(() => {
        flushHandle = null;
        flushMutations();
      }, 16) as unknown as number;
    }
  };

  const handleMutationRecords = (records: MutationRecord[]) => {
    if (!recording) return;
    for (let i = 0; i < records.length; i++) {
      const r = records[i]!;
      if (r.type === "childList") {
        for (let j = 0; j < r.removedNodes.length; j++) {
          pending.removedNodes.add(r.removedNodes[j]!);
        }
        for (let j = 0; j < r.addedNodes.length; j++) {
          pending.addedNodes.add(r.addedNodes[j]!);
        }
      } else if (r.type === "characterData") {
        pending.textTargets.add(r.target);
      } else if (r.type === "attributes" && r.attributeName) {
        const el = r.target as Element;
        let set = pending.attrTargets.get(el);
        if (!set) {
          set = new Set();
          pending.attrTargets.set(el, set);
        }
        set.add(r.attributeName);
      }
    }
    scheduleFlush();
  };

  const scheduleRaf = (fn: () => void): { id: number; isRaf: boolean } => {
    if (typeof win.requestAnimationFrame === "function") {
      return { id: win.requestAnimationFrame(fn), isRaf: true };
    }
    return { id: win.setTimeout(fn, 16) as unknown as number, isRaf: false };
  };

  const cancelRaf = (handle: number | null, isRaf = true) => {
    if (handle === null) return;
    if (isRaf && typeof win.cancelAnimationFrame === "function") {
      win.cancelAnimationFrame(handle);
    } else {
      clearTimeout(handle);
    }
  };

  const installCssHooks = () => {
    const CSSSheetCtor = win.CSSStyleSheet;
    if (!CSSSheetCtor?.prototype) return;

    const proto = CSSSheetCtor.prototype;
    const origInsertRule = proto.insertRule;
    const origDeleteRule = proto.deleteRule;
    const origReplace = proto.replace;
    const origReplaceSync = proto.replaceSync;

    if (typeof origInsertRule === "function") {
      proto.insertRule = function (
        this: CSSStyleSheet,
        rule: string,
        index?: number
      ): number {
        const res =
          index !== undefined
            ? origInsertRule.call(this, rule, index)
            : origInsertRule.call(this, rule);
        if (recording) {
          const sheetId = sheetRegistry.getId(this);
          if (sheetId !== undefined && trackedSheets.has(sheetId)) {
            const processed = processCssText(rule, this.href || getBaseUrl(), {
              onAsset: handleAsset,
              augmentPseudoStates,
            });
            emit([
              nowMs(),
              "css",
              { epoch, op: "insert", sheetId, idx: res, rule: processed },
            ]);
          }
        }
        return res;
      };
      cleanups.push(() => {
        proto.insertRule = origInsertRule;
      });
    }

    if (typeof origDeleteRule === "function") {
      proto.deleteRule = function (this: CSSStyleSheet, index: number): void {
        origDeleteRule.call(this, index);
        if (recording) {
          const sheetId = sheetRegistry.getId(this);
          if (sheetId !== undefined && trackedSheets.has(sheetId)) {
            emit([nowMs(), "css", { epoch, op: "delete", sheetId, idx: index }]);
          }
        }
      };
      cleanups.push(() => {
        proto.deleteRule = origDeleteRule;
      });
    }

    if (typeof origReplace === "function") {
      proto.replace = function (
        this: CSSStyleSheet,
        text: string
      ): Promise<CSSStyleSheet> {
        const promise = origReplace.call(this, text);
        if (recording) {
          const sheetId = sheetRegistry.getId(this);
          if (sheetId !== undefined && trackedSheets.has(sheetId)) {
            const processed = processCssText(text, this.href || getBaseUrl(), {
              onAsset: handleAsset,
              augmentPseudoStates,
            });
            emit([
              nowMs(),
              "css",
              { epoch, op: "replace", sheetId, css: processed },
            ]);
          }
        }
        return promise;
      };
      cleanups.push(() => {
        proto.replace = origReplace;
      });
    }

    if (typeof origReplaceSync === "function") {
      proto.replaceSync = function (this: CSSStyleSheet, text: string): void {
        origReplaceSync.call(this, text);
        if (recording) {
          const sheetId = sheetRegistry.getId(this);
          if (sheetId !== undefined && trackedSheets.has(sheetId)) {
            const processed = processCssText(text, this.href || getBaseUrl(), {
              onAsset: handleAsset,
              augmentPseudoStates,
            });
            emit([
              nowMs(),
              "css",
              { epoch, op: "replace", sheetId, css: processed },
            ]);
          }
        }
      };
      cleanups.push(() => {
        proto.replaceSync = origReplaceSync;
      });
    }

    // Intercept adoptedStyleSheets setter on Document and ShadowRoot
    const hookAdopted = (targetProto: object | undefined, ownerKind: "doc" | "sr") => {
      if (!targetProto) return;
      const desc = Object.getOwnPropertyDescriptor(targetProto, "adoptedStyleSheets");
      if (!desc?.set || !desc?.get || !desc.configurable) return;

      const origGet = desc.get;
      const origSet = desc.set;

      Object.defineProperty(targetProto, "adoptedStyleSheets", {
        configurable: true,
        enumerable: desc.enumerable ?? true,
        get() {
          return origGet.call(this);
        },
        set(sheets: CSSStyleSheet[]) {
          origSet.call(this, sheets);
          if (!recording || !Array.isArray(sheets)) return;
          const ownerId =
            ownerKind === "doc"
              ? 0
              : nodeRegistry.getId(this as unknown as Node);
          if (ownerId === undefined) return;

          const t = nowMs();
          const sheetIds: number[] = [];
          for (let i = 0; i < sheets.length; i++) {
            const sheet = sheets[i];
            if (!sheet) continue;
            const id = sheetRegistry.getOrCreate(sheet);
            sheetIds.push(id);
            if (!trackedSheets.has(id)) {
              trackedSheets.add(id);
              const { record } = serializeStyleSheet(sheet, sheetRegistry, {
                baseUrl: getBaseUrl(),
                adopted: true,
                onAsset: handleAsset,
                augmentPseudoStates,
              });
              emit([t, "css", { epoch, op: "add", sheetId: id, css: record.css }]);
            }
          }
          emit([t, "css", { epoch, op: "adopted", ownerId, sheetIds }]);
        },
      });

      cleanups.push(() => {
        Object.defineProperty(targetProto, "adoptedStyleSheets", desc);
      });
    };

    hookAdopted(win.Document?.prototype, "doc");
    hookAdopted(win.ShadowRoot?.prototype, "sr");
  };

  const installShadowAndTopLayerHooks = () => {
    // Dynamically observe newly attached open ShadowRoots
    const ElementProto = win.Element?.prototype;
    if (ElementProto && typeof ElementProto.attachShadow === "function") {
      const origAttachShadow = ElementProto.attachShadow;
      ElementProto.attachShadow = function (
        this: Element,
        init: ShadowRootInit
      ): ShadowRoot {
        const sr = origAttachShadow.call(this, init);
        if (recording && init?.mode === "open") {
          observeShadowRoot(sr);
          const hostId = nodeRegistry.getId(this);
          if (hostId !== undefined && nodeRegistry.getId(sr) === undefined) {
            const srId = nodeRegistry.getOrCreate(sr);
            emit([
              nowMs(),
              "mut",
              {
                epoch,
                add: [{ p: hostId, prev: null, n: [srId, "#s", "open"] }],
              },
            ]);
          }
        }
        return sr;
      };
      cleanups.push(() => {
        ElementProto.attachShadow = origAttachShadow;
      });
    }

    // Fallback Top-Layer tracking when :modal / :popover-open pseudo-classes aren't supported
    const DialogProto = (
      win as unknown as {
        HTMLDialogElement?: {
          prototype: { showModal?: () => void; close?: (r?: string) => void };
        };
      }
    ).HTMLDialogElement?.prototype;
    if (DialogProto?.showModal) {
      const origShowModal = DialogProto.showModal;
      const origClose = DialogProto.close;
      DialogProto.showModal = function (this: Element) {
        modalDialogs.add(this);
        return origShowModal.call(this);
      };
      if (origClose) {
        DialogProto.close = function (this: Element, ret?: string) {
          modalDialogs.delete(this);
          return origClose.call(this, ret);
        };
      }
      cleanups.push(() => {
        DialogProto.showModal = origShowModal;
        if (origClose) DialogProto.close = origClose;
      });
    }

    const HTMLElProto = win.HTMLElement?.prototype as
      | (HTMLElement & {
          showPopover?: () => void;
          hidePopover?: () => void;
        })
      | undefined;
    if (HTMLElProto && typeof HTMLElProto.showPopover === "function") {
      const origShowPopover = HTMLElProto.showPopover;
      const origHidePopover = HTMLElProto.hidePopover;
      HTMLElProto.showPopover = function (this: Element) {
        openPopovers.add(this);
        return origShowPopover.call(this);
      };
      if (typeof origHidePopover === "function") {
        HTMLElProto.hidePopover = function (this: Element) {
          openPopovers.delete(this);
          return origHidePopover.call(this);
        };
      }
      cleanups.push(() => {
        HTMLElProto.showPopover = origShowPopover;
        if (origHidePopover) HTMLElProto.hidePopover = origHidePopover;
      });
    }
  };

  const installInteractionListeners = () => {
    // 1. Live form state (`inp`)
    const onInput = (ev: Event) => {
      if (!recording) return;
      const target = ev.composedPath?.()[0] ?? ev.target;
      if (!(target instanceof win.Element)) return;
      const id = nodeRegistry.getId(target);
      if (id === undefined) return;
      const state = readInputState(target, id);
      if (!state) return;
      emit([nowMs(), "inp", { epoch, ...state }]);
    };
    doc.addEventListener("input", onInput, { capture: true, passive: true });
    doc.addEventListener("change", onInput, { capture: true, passive: true });
    cleanups.push(() => {
      doc.removeEventListener("input", onInput, { capture: true });
      doc.removeEventListener("change", onInput, { capture: true });
    });

    // 2. rAF-throttled scroll (`scr`)
    let scrollIsRaf = true;
    const onScroll = (ev: Event) => {
      if (!recording) return;
      const target = ev.target;
      if (target === doc || target === win || target === doc.documentElement) {
        pendingScrolls.set(0, {
          x: Math.round(win.scrollX ?? 0),
          y: Math.round(win.scrollY ?? 0),
        });
      } else if (target && (target as Node).nodeType === NODE_ELEMENT) {
        const el = target as Element;
        const id = nodeRegistry.getId(el);
        if (id !== undefined) {
          pendingScrolls.set(id, {
            x: Math.round(el.scrollLeft),
            y: Math.round(el.scrollTop),
          });
        }
      } else {
        return;
      }
      if (scrollHandle === null) {
        const h = scheduleRaf(() => {
          scrollHandle = null;
          const t = nowMs();
          for (const [id, pos] of pendingScrolls) {
            emit([t, "scr", { epoch, id, x: pos.x, y: pos.y }]);
          }
          pendingScrolls.clear();
        });
        scrollHandle = h.id;
        scrollIsRaf = h.isRaf;
      }
    };
    doc.addEventListener("scroll", onScroll, { capture: true, passive: true });
    cleanups.push(() => {
      doc.removeEventListener("scroll", onScroll, { capture: true });
      cancelRaf(scrollHandle, scrollIsRaf);
      scrollHandle = null;
    });

    // 3. Pointer events (`ptr`): rAF-throttled moves, exact down/up/click
    const emitPtr = (k: "m" | "d" | "u" | "c", ev: MouseEvent) => {
      const rawTarget = (ev.composedPath?.()[0] ?? ev.target) as Node | null;
      const el =
        rawTarget && rawTarget.nodeType === NODE_ELEMENT
          ? (rawTarget as Element)
          : rawTarget?.parentElement ?? null;
      const id = el ? nodeRegistry.getId(el) : undefined;
      const hover = getHoverChainIds(el, nodeRegistry);
      const focus = getDeepActiveElementId(doc, nodeRegistry);

      const payload: PtrPayload = {
        epoch,
        k,
        x: Math.round(ev.clientX),
        y: Math.round(ev.clientY),
      };
      if (id !== undefined) payload.id = id;
      if (hover.length > 0) payload.hover = hover;
      if (focus !== undefined) payload.focus = focus;
      if (k !== "m" && el) {
        payload.sel = buildSelector(el);
        const label = getAccessibleLabel(el);
        if (label) payload.label = label;
      }
      emit([nowMs(), "ptr", payload]);
    };

    let ptrMoveIsRaf = true;
    const onPointerMove = (ev: Event) => {
      if (!recording) return;
      pendingPtrMove = ev as MouseEvent;
      if (ptrMoveHandle === null) {
        const h = scheduleRaf(() => {
          ptrMoveHandle = null;
          if (pendingPtrMove) {
            const m = pendingPtrMove;
            pendingPtrMove = null;
            emitPtr("m", m);
          }
        });
        ptrMoveHandle = h.id;
        ptrMoveIsRaf = h.isRaf;
      }
    };
    const onPointerDown = (ev: Event) => {
      if (recording) emitPtr("d", ev as MouseEvent);
    };
    const onPointerUp = (ev: Event) => {
      if (recording) emitPtr("u", ev as MouseEvent);
    };
    const onClick = (ev: Event) => {
      if (recording) emitPtr("c", ev as MouseEvent);
    };

    doc.addEventListener("pointermove", onPointerMove, {
      capture: true,
      passive: true,
    });
    doc.addEventListener("pointerdown", onPointerDown, {
      capture: true,
      passive: true,
    });
    doc.addEventListener("pointerup", onPointerUp, {
      capture: true,
      passive: true,
    });
    doc.addEventListener("click", onClick, { capture: true, passive: true });
    cleanups.push(() => {
      doc.removeEventListener("pointermove", onPointerMove, { capture: true });
      doc.removeEventListener("pointerdown", onPointerDown, { capture: true });
      doc.removeEventListener("pointerup", onPointerUp, { capture: true });
      doc.removeEventListener("click", onClick, { capture: true });
      cancelRaf(ptrMoveHandle, ptrMoveIsRaf);
      ptrMoveHandle = null;
    });

    // 4. Text selection (`sel`)
    let selIsRaf = true;
    const onSelectionChange = () => {
      if (!recording || selHandle !== null) return;
      const h = scheduleRaf(() => {
        selHandle = null;
        const selection = doc.getSelection?.();
        if (!selection || !selection.anchorNode || !selection.focusNode) return;
        const aId = nodeRegistry.getId(selection.anchorNode);
        const fId = nodeRegistry.getId(selection.focusNode);
        if (aId === undefined || fId === undefined) return;
        emit([
          nowMs(),
          "sel",
          {
            epoch,
            aId,
            aOff: selection.anchorOffset,
            fId,
            fOff: selection.focusOffset,
          },
        ]);
      });
      selHandle = h.id;
      selIsRaf = h.isRaf;
    };
    doc.addEventListener("selectionchange", onSelectionChange, { passive: true });
    cleanups.push(() => {
      doc.removeEventListener("selectionchange", onSelectionChange);
      cancelRaf(selHandle, selIsRaf);
      selHandle = null;
    });

    // 5. Viewport resize (`vp`)
    let vpIsRaf = true;
    const onResize = () => {
      if (!recording || vpHandle !== null) return;
      const h = scheduleRaf(() => {
        vpHandle = null;
        emit([nowMs(), "vp", getViewport(doc)]);
      });
      vpHandle = h.id;
      vpIsRaf = h.isRaf;
    };
    win.addEventListener?.("resize", onResize, { passive: true });
    cleanups.push(() => {
      win.removeEventListener?.("resize", onResize);
      cancelRaf(vpHandle, vpIsRaf);
      vpHandle = null;
    });

    // 6. SPA Navigation (`nav`)
    const emitSpaNav = () => {
      if (!recording) return;
      const t = nowMs();
      const url = doc.URL || getBaseUrl();
      const title = doc.title || "";
      pages.push({ t, url, title, epoch });
      emit([t, "nav", { epoch, url, title, kind: "spa" }]);
    };

    const history = win.history;
    if (history) {
      const origPushState = history.pushState;
      const origReplaceState = history.replaceState;
      if (typeof origPushState === "function") {
        history.pushState = function (
          data: unknown,
          unused: string,
          url?: string | URL | null
        ) {
          const res = origPushState.call(this, data, unused, url);
          emitSpaNav();
          return res;
        };
        cleanups.push(() => {
          history.pushState = origPushState;
        });
      }
      if (typeof origReplaceState === "function") {
        history.replaceState = function (
          data: unknown,
          unused: string,
          url?: string | URL | null
        ) {
          const res = origReplaceState.call(this, data, unused, url);
          emitSpaNav();
          return res;
        };
        cleanups.push(() => {
          history.replaceState = origReplaceState;
        });
      }
    }
    const onPopState = () => emitSpaNav();
    win.addEventListener?.("popstate", onPopState, { passive: true });
    cleanups.push(() => {
      win.removeEventListener?.("popstate", onPopState);
    });
  };

  const captureCanvasAndVideoFrames = () => {
    if (!recording || canvasFps <= 0) return;
    const media = doc.querySelectorAll("canvas, video");
    const vw = win.innerWidth || 1280;
    const vh = win.innerHeight || 800;

    for (let i = 0; i < media.length; i++) {
      const el = media[i] as HTMLCanvasElement | HTMLVideoElement;
      const id = nodeRegistry.getId(el);
      if (id === undefined) continue;

      const rect = el.getBoundingClientRect();
      if (
        rect.width < 2 ||
        rect.height < 2 ||
        rect.bottom < 0 ||
        rect.right < 0 ||
        rect.top > vh ||
        rect.left > vw
      ) {
        continue;
      }

      const tag = el.localName.toLowerCase();
      let srcCanvas: HTMLCanvasElement | null = null;
      let w = 0;
      let h = 0;

      if (tag === "canvas") {
        srcCanvas = el as HTMLCanvasElement;
        w = srcCanvas.width;
        h = srcCanvas.height;
        if (w < 2 || h < 2) continue;
      } else {
        const video = el as HTMLVideoElement;
        if (video.readyState < 2 || video.videoWidth < 2 || video.videoHeight < 2) {
          continue;
        }
        w = video.videoWidth;
        h = video.videoHeight;
        try {
          srcCanvas = doc.createElement("canvas");
          srcCanvas.width = w;
          srcCanvas.height = h;
          const ctx = srcCanvas.getContext("2d");
          if (!ctx) continue;
          ctx.drawImage(video, 0, 0, w, h);
        } catch {
          continue;
        }
      }

      // Compute fast pixel hash to skip unchanged frames
      let hash: number;
      try {
        const ctx = srcCanvas.getContext("2d");
        if (!ctx) continue;
        const imgData = ctx.getImageData(0, 0, w, h);
        hash = hashBytesFast(imgData.data);
      } catch {
        // Cross-origin tainted canvas
        continue;
      }

      if (canvasHashes.get(el) === hash) continue;
      canvasHashes.set(el, hash);

      let dataUrl = "";
      let mime = "image/webp";
      try {
        dataUrl = srcCanvas.toDataURL("image/webp", 0.78);
        if (!dataUrl.startsWith("data:image/webp")) {
          mime = "image/png";
          dataUrl = srcCanvas.toDataURL("image/png");
        }
      } catch {
        continue;
      }

      const syntheticUrl = `dcast://canvas/${id}-${++canvasCounter.n}`;
      const bytes = dataUrlToBytes(dataUrl);
      const replaced = handleAsset({
        url: syntheticUrl,
        kind: tag === "video" ? "video" : "canvas",
        mime,
        bytes,
        dataUrl,
        width: w,
        height: h,
      });
      const assetRef =
        typeof replaced === "string"
          ? replaced.replace(/^dcast:\/\/a\//, "")
          : syntheticUrl;

      emit([nowMs(), "can", { epoch, id, asset: assetRef, w, h }]);
    }
  };

  const installTraceHooks = () => {
    if (!trace) return;

    // 1. Console hooks (`log`)
    const con = win.console;
    if (con) {
      const levels = ["log", "info", "warn", "error"] as const;
      for (const lvl of levels) {
        const orig = con[lvl];
        if (typeof orig !== "function") continue;
        con[lvl] = function (...args: unknown[]) {
          if (recording && !inInternalEmit) {
            emit([nowMs(), "log", { lvl, text: formatConsoleArgs(args) }]);
          }
          return orig.apply(con, args);
        };
        cleanups.push(() => {
          con[lvl] = orig;
        });
      }
    }

    // 2. fetch hook (`net`, strips Authorization/Cookie headers by default)
    if (typeof win.fetch === "function") {
      const origFetch = win.fetch;
      win.fetch = function (
        input: RequestInfo | URL,
        init?: RequestInit
      ): Promise<Response> {
        if (!recording) return origFetch.call(win, input, init);

        const started = Date.now();
        const url =
          typeof input === "string"
            ? input
            : input instanceof URL
              ? input.href
              : input.url;
        const method = (
          init?.method ||
          (typeof Request !== "undefined" && input instanceof Request
            ? input.method
            : "GET")
        ).toUpperCase();
        // Sanitize headers (never leak Authorization / Cookie)
        void stripSensitiveHeaders(
          init?.headers ||
            (typeof Request !== "undefined" && input instanceof Request
              ? input.headers
              : undefined)
        );
        const reqBytes = estimateBodyBytes(init?.body);

        return origFetch.call(win, input, init).then(
          (res) => {
            if (recording) {
              const durMs = Math.max(0, Date.now() - started);
              const cl = res.headers?.get?.("content-length");
              const resBytes = cl ? Number(cl) || undefined : undefined;
              emit([
                nowMs(),
                "net",
                {
                  method,
                  url,
                  status: res.status,
                  durMs,
                  ...(reqBytes !== undefined ? { reqBytes } : {}),
                  ...(resBytes !== undefined ? { resBytes } : {}),
                },
              ]);
            }
            return res;
          },
          (err) => {
            if (recording) {
              const durMs = Math.max(0, Date.now() - started);
              emit([
                nowMs(),
                "net",
                {
                  method,
                  url,
                  status: 0,
                  durMs,
                  ...(reqBytes !== undefined ? { reqBytes } : {}),
                },
              ]);
            }
            throw err;
          }
        );
      };
      cleanups.push(() => {
        win.fetch = origFetch;
      });
    }

    // 3. XMLHttpRequest hook (`net`, strips Authorization/Cookie headers by default)
    const XHR = win.XMLHttpRequest;
    if (XHR?.prototype) {
      const origOpen = XHR.prototype.open;
      const origSend = XHR.prototype.send;
      const origSetHeader = XHR.prototype.setRequestHeader;
      const metaMap = new WeakMap<
        XMLHttpRequest,
        { method: string; url: string; headers: Record<string, string> }
      >();

      XHR.prototype.open = function (
        this: XMLHttpRequest,
        method: string,
        url: string | URL,
        async?: boolean,
        username?: string | null,
        password?: string | null
      ) {
        metaMap.set(this, {
          method: method.toUpperCase(),
          url: String(url),
          headers: {},
        });
        return origOpen.call(
          this,
          method,
          url,
          async ?? true,
          username ?? null,
          password ?? null
        );
      };

      if (typeof origSetHeader === "function") {
        XHR.prototype.setRequestHeader = function (
          this: XMLHttpRequest,
          name: string,
          value: string
        ) {
          const meta = metaMap.get(this);
          if (meta) meta.headers[name] = value;
          return origSetHeader.call(this, name, value);
        };
      }

      XHR.prototype.send = function (
        this: XMLHttpRequest,
        body?: Document | XMLHttpRequestBodyInit | null
      ) {
        const meta = metaMap.get(this);
        if (recording && meta) {
          const started = Date.now();
          // Strip sensitive headers so they are never retained
          meta.headers = stripSensitiveHeaders(meta.headers);
          const reqBytes = estimateBodyBytes(body);
          const onLoadEnd = () => {
            this.removeEventListener("loadend", onLoadEnd);
            if (!recording) return;
            const durMs = Math.max(0, Date.now() - started);
            const cl = this.getResponseHeader?.("content-length");
            const resBytes = cl ? Number(cl) || undefined : undefined;
            emit([
              nowMs(),
              "net",
              {
                method: meta.method,
                url: meta.url,
                status: this.status,
                durMs,
                ...(reqBytes !== undefined ? { reqBytes } : {}),
                ...(resBytes !== undefined ? { resBytes } : {}),
              },
            ]);
          };
          this.addEventListener("loadend", onLoadEnd, { once: true });
        }
        return origSend.call(this, body);
      };

      cleanups.push(() => {
        XHR.prototype.open = origOpen;
        XHR.prototype.send = origSend;
        if (origSetHeader) XHR.prototype.setRequestHeader = origSetHeader;
      });
    }
  };

  const controller: CaptureController = {
    get isRecording() {
      return recording;
    },

    start() {
      if (recording) return;
      recording = true;
      startTime = Date.now();
      createdAt = new Date().toISOString();
      events = [];
      pages = [];
      markers = [];
      trackedSheets.clear();
      pending = createEmptyBatch();
      nodeRegistry.reset(doc);
      sheetRegistry.reset();

      // Create MutationObserver before initial keyframe so onShadowRoot observes existing ShadowRoots
      if (typeof win.MutationObserver === "function") {
        observer = new win.MutationObserver(handleMutationRecords);
        observedRoots.add(doc);
        observer.observe(doc, {
          childList: true,
          attributes: true,
          characterData: true,
          subtree: true,
        });
      }

      const url = doc.URL || getBaseUrl();
      const title = doc.title || "";
      pages.push({ t: 0, url, title, epoch });
      emit([0, "nav", { epoch, url, title, kind: "load" }]);
      emitKeyframe(0);

      installCssHooks();
      installShadowAndTopLayerHooks();
      installInteractionListeners();
      installTraceHooks();

      if (kfIntervalMs > 0) {
        kfTimer = setInterval(() => {
          if (!recording) return;
          const t = nowMs();
          if (t - lastKfTime >= kfIntervalMs) {
            flushMutations();
            emitKeyframe(t);
          }
        }, Math.max(250, Math.min(kfIntervalMs, 1000)));
      }

      if (canvasFps > 0) {
        const intervalMs = Math.max(100, Math.round(1000 / canvasFps));
        canvasTimer = setInterval(() => {
          if (recording) captureCanvasAndVideoFrames();
        }, intervalMs);
      }
    },

    stop() {
      if (!recording) return;
      flushMutations();
      recording = false;

      if (kfTimer !== null) {
        clearInterval(kfTimer);
        kfTimer = null;
      }
      if (canvasTimer !== null) {
        clearInterval(canvasTimer);
        canvasTimer = null;
      }
      if (observer) {
        observer.disconnect();
        observer = null;
      }

      // Restore all hooks & remove event listeners in reverse order
      while (cleanups.length > 0) {
        const fn = cleanups.pop()!;
        try {
          fn();
        } catch {
          // ignore
        }
      }
    },

    mark(
      name: string,
      data?: unknown,
      opts?: { label?: string; id?: number; sel?: string }
    ) {
      const t = startTime > 0 ? nowMs() : 0;
      const payload: {
        name: string;
        label?: string;
        id?: number;
        sel?: string;
        data?: unknown;
      } = { name };
      if (opts?.label !== undefined) payload.label = opts.label;
      if (opts?.id !== undefined) payload.id = opts.id;
      if (opts?.sel !== undefined) payload.sel = opts.sel;
      if (data !== undefined) payload.data = data;

      markers.push({
        t,
        name,
        ...(opts?.label !== undefined ? { label: opts.label } : {}),
        ...(opts?.id !== undefined ? { targetId: opts.id } : {}),
        ...(data !== undefined ? { data } : {}),
      });

      emit([t, "mark", payload]);
    },

    snapshot(): FrameSnapshot {
      return serializeCurrentFrame();
    },

    flush() {
      flushMutations();
    },

    getEvents(): DcastEvent[] {
      return events.slice();
    },

    exportJson(): DcastDocument {
      if (recording) flushMutations();

      const exportedEvents = events.slice();
      const t0 = exportedEvents.length > 0 ? exportedEvents[0]![0] : 0;
      const normalizedEvents: DcastEvent[] =
        t0 === 0
          ? exportedEvents
          : exportedEvents.map(([t, code, payload]) => [
              Math.max(0, t - t0),
              code,
              payload,
            ] as DcastEvent);

      const durationMs =
        normalizedEvents.length > 0
          ? normalizedEvents[normalizedEvents.length - 1]![0]
          : 0;

      const normalizedPages = pages
        .filter((p) => p.t >= t0)
        .map((p) => ({ ...p, t: Math.max(0, p.t - t0) }));
      if (normalizedPages.length === 0) {
        normalizedPages.push({
          t: 0,
          url: doc.URL || getBaseUrl(),
          title: doc.title || "",
          epoch,
        });
      }

      const normalizedMarkers = markers
        .filter((m) => m.t >= t0)
        .map((m) => ({ ...m, t: Math.max(0, m.t - t0) }));

      const meta: DcastMeta = {
        createdAt,
        generator: GENERATOR_VERSION,
        title: doc.title || "",
        url: doc.URL || getBaseUrl(),
        viewport: getViewport(doc),
        colorScheme: getColorScheme(doc),
        durationMs,
        pages: normalizedPages,
      };
      if (normalizedMarkers.length > 0) {
        meta.markers = normalizedMarkers;
      }

      return {
        v: 1,
        meta,
        assets: {},
        events: normalizedEvents,
      };
    },
  };

  return controller;
}
