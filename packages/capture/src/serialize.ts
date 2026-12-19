/**
 * Clean-room DOM + CSSOM + Shadow DOM Serializer for .dcast v1.
 * Matches SCHEMA.md §3 and §5 strictly with zero runtime dependencies.
 */

import { processCssText } from "./css.js";
import { NodeRegistry, SheetRegistry } from "./registry.js";
import {
  PASSWORD_MASK,
  isForbiddenMeta,
  isForbiddenTag,
  isForbiddenUri,
  isPasswordInput,
  resolveUrl,
  sanitizeAttribute,
} from "./sanitize.js";
import type {
  AssetCallback,
  AssetHint,
  DomNode,
  FrameSnapshot,
  InputState,
  SerializeOptions,
  StyleSheetRecord,
  TopLayerState,
} from "./types.js";

const SVG_NS = "http://www.w3.org/2000/svg";
const MATH_NS = "http://www.w3.org/1998/Math/MathML";

const NODE_ELEMENT = 1;
const NODE_TEXT = 3;
const NODE_COMMENT = 8;
const NODE_DOCUMENT = 9;
const NODE_DOCUMENT_TYPE = 10;

export function getElementNamespace(el: Element): "svg" | "math" | undefined {
  const ns = el.namespaceURI;
  if (ns === SVG_NS) return "svg";
  if (ns === MATH_NS) return "math";
  return undefined;
}

export function getColorScheme(doc: Document): "light" | "dark" {
  try {
    const win = doc.defaultView;
    if (win && typeof win.matchMedia === "function") {
      if (win.matchMedia("(prefers-color-scheme: dark)").matches) {
        return "dark";
      }
    }
  } catch {
    // ignore
  }
  return "light";
}

export function getViewport(doc: Document): { w: number; h: number; dpr: number } {
  const win = doc.defaultView;
  const w = win?.innerWidth || doc.documentElement?.clientWidth || 1280;
  const h = win?.innerHeight || doc.documentElement?.clientHeight || 800;
  const dpr = win?.devicePixelRatio || 1;
  return { w, h, dpr };
}

/**
 * Reads live form state for an input/textarea/select element.
 * ALWAYS masks `input[type="password"]` value to `"••••"`.
 */
export function readInputState(el: Element, id: number): InputState | null {
  const tag = el.localName.toLowerCase();
  if (tag === "input") {
    const input = el as HTMLInputElement;
    const type = (el.getAttribute("type") || input.type || "text").toLowerCase();
    if (type === "password") {
      return { id, val: PASSWORD_MASK };
    }
    if (type === "checkbox" || type === "radio") {
      return { id, chk: Boolean(input.checked) };
    }
    if (type === "file") {
      return { id, val: "" };
    }
    return { id, val: input.value ?? "" };
  }
  if (tag === "textarea") {
    const ta = el as HTMLTextAreaElement;
    return { id, val: ta.value ?? "" };
  }
  if (tag === "select") {
    const sel = el as HTMLSelectElement;
    return { id, sel: sel.selectedIndex ?? -1 };
  }
  return null;
}

function isModalDialog(el: Element, modalDialogs?: WeakSet<Element>): boolean {
  if (el.localName.toLowerCase() !== "dialog") return false;
  if (modalDialogs?.has(el)) return true;
  try {
    return el.matches(":modal");
  } catch {
    return false;
  }
}

function isOpenPopover(el: Element, openPopovers?: WeakSet<Element>): boolean {
  if (!el.hasAttribute("popover")) return false;
  if (openPopovers?.has(el)) return true;
  try {
    return el.matches(":popover-open");
  } catch {
    return false;
  }
}

/**
 * Rasterizes a loaded `blob:` `<img>` into a data URL + byte array via offscreen canvas
 * so the image survives `URL.revokeObjectURL` or session end.
 */
export function rasterizeBlobImage(
  img: HTMLImageElement,
  doc: Document,
  blobCache?: Map<string, string>
): { dataUrl: string; bytes?: Uint8Array; mime: string } | null {
  const src = img.currentSrc || img.getAttribute("src") || "";
  if (!src.startsWith("blob:")) return null;

  const cached = blobCache?.get(src);
  if (cached) {
    const mimeMatch = /^data:([^;,]+)/i.exec(cached);
    return { dataUrl: cached, mime: mimeMatch?.[1] ?? "image/png" };
  }

  if (!img.complete || img.naturalWidth <= 0 || img.naturalHeight <= 0) {
    return null;
  }

  try {
    const canvas = doc.createElement("canvas");
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    ctx.drawImage(img, 0, 0);

    let dataUrl = "";
    let mime = "image/webp";
    try {
      dataUrl = canvas.toDataURL("image/webp", 0.88);
      if (!dataUrl.startsWith("data:image/webp")) {
        mime = "image/png";
        dataUrl = canvas.toDataURL("image/png");
      }
    } catch {
      mime = "image/png";
      dataUrl = canvas.toDataURL("image/png");
    }

    if (!dataUrl || !dataUrl.startsWith("data:")) return null;
    blobCache?.set(src, dataUrl);
    return { dataUrl, bytes: dataUrlToBytes(dataUrl), mime };
  } catch {
    // Tainted canvas or canvas unsupported (e.g. jsdom without node-canvas)
    return null;
  }
}

export function dataUrlToBytes(dataUrl: string): Uint8Array | undefined {
  const commaIdx = dataUrl.indexOf(",");
  if (commaIdx === -1) return undefined;
  const header = dataUrl.slice(0, commaIdx);
  const payload = dataUrl.slice(commaIdx + 1);
  if (/;base64$/i.test(header)) {
    try {
      const bin = atob(payload);
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) {
        out[i] = bin.charCodeAt(i);
      }
      return out;
    } catch {
      return undefined;
    }
  }
  try {
    return new TextEncoder().encode(decodeURIComponent(payload));
  } catch {
    return undefined;
  }
}

/**
 * Safely reads CSS rules from a CSSStyleSheet. Returns null on CORS SecurityError.
 */
export function readStyleSheetCss(sheet: CSSStyleSheet): string | null {
  try {
    const rules = sheet.cssRules;
    if (!rules) return null;
    const parts: string[] = [];
    for (let i = 0; i < rules.length; i++) {
      const rule = rules[i];
      if (rule) parts.push(rule.cssText);
    }
    return parts.join("\n");
  } catch {
    return null;
  }
}

/**
 * Serializes a single CSSStyleSheet into a StyleSheetRecord with stylesheet-relative
 * URL resolution and optional pseudo-state augmentation.
 */
export function serializeStyleSheet(
  sheet: CSSStyleSheet,
  sheetRegistry: SheetRegistry,
  options: {
    baseUrl: string;
    adopted?: boolean;
    onAsset?: AssetCallback;
    augmentPseudoStates?: boolean;
  }
): { record: StyleSheetRecord; readable: boolean } {
  const id = sheetRegistry.getOrCreate(sheet);
  const sheetBaseUrl = sheet.href || options.baseUrl;
  const rawCss = readStyleSheetCss(sheet);
  let css = "";
  let readable = false;

  if (rawCss !== null) {
    readable = true;
    css = processCssText(rawCss, sheetBaseUrl, {
      onAsset: options.onAsset,
      augmentPseudoStates: options.augmentPseudoStates,
    });
  } else {
    // Fallback: if ownerNode is a <style> tag with textContent, read it directly
    const owner = sheet.ownerNode as Element | null;
    if (owner && owner.localName?.toLowerCase() === "style" && owner.textContent) {
      readable = true;
      css = processCssText(owner.textContent, sheetBaseUrl, {
        onAsset: options.onAsset,
        augmentPseudoStates: options.augmentPseudoStates,
      });
    }
  }

  const record: StyleSheetRecord = { id, css };
  const mediaText = sheet.media?.mediaText?.trim();
  if (mediaText) record.media = mediaText;
  if (sheet.disabled) record.disabled = true;
  if (options.adopted) record.adopted = true;
  return { record, readable };
}

/**
 * Collects currently open Top-Layer elements (`dialog:modal` and `[popover]:popover-open`).
 */
export function collectTopLayer(
  root: Document | ShadowRoot,
  nodeRegistry: NodeRegistry,
  options?: { modalDialogs?: WeakSet<Element>; openPopovers?: WeakSet<Element> }
): TopLayerState[] {
  const result: TopLayerState[] = [];
  const seen = new Set<Element>();

  const pushIfTopLayer = (el: Element) => {
    if (seen.has(el)) return;
    if (isModalDialog(el, options?.modalDialogs)) {
      const id = nodeRegistry.getId(el);
      if (id !== undefined) {
        seen.add(el);
        result.push({ id, kind: "dialog-modal" });
      }
    } else if (isOpenPopover(el, options?.openPopovers)) {
      const id = nodeRegistry.getId(el);
      if (id !== undefined) {
        seen.add(el);
        result.push({ id, kind: "popover" });
      }
    }
  };

  // Query dialogs and popovers directly for speed
  const candidates = root.querySelectorAll("dialog, [popover]");
  for (let i = 0; i < candidates.length; i++) {
    const el = candidates[i];
    if (el) pushIfTopLayer(el);
  }

  // Recurse into open shadow roots
  const all = root.querySelectorAll("*");
  for (let i = 0; i < all.length; i++) {
    const el = all[i] as Element & { shadowRoot?: ShadowRoot | null };
    if (el?.shadowRoot && el.shadowRoot.mode === "open") {
      const nested = collectTopLayer(el.shadowRoot, nodeRegistry, options);
      for (const entry of nested) result.push(entry);
    }
  }

  return result;
}

interface InternalContext {
  doc: Document;
  baseUrl: string;
  includeComments: boolean;
  augmentPseudoStates: boolean;
  onAsset?: AssetCallback;
  blobCache: Map<string, string>;
  modalDialogs?: WeakSet<Element>;
  openPopovers?: WeakSet<Element>;
  onShadowRoot?: (root: ShadowRoot) => void;
  nodeRegistry: NodeRegistry;
  sheetRegistry: SheetRegistry;
  sheets: StyleSheetRecord[];
  seenSheetIds: Set<number>;
  inlinedOwnerNodes: Map<Node, number>;
  inputs: InputState[];
  topLayer: TopLayerState[];
}

function notifyAsset(
  ctx: InternalContext,
  hint: AssetHint
): string | undefined {
  if (!ctx.onAsset) return undefined;
  const res = ctx.onAsset(hint);
  if (typeof res === "string" && !isForbiddenUri(res)) {
    return res;
  }
  return undefined;
}

function resolveSvgFragmentAsset(
  rawHref: string,
  baseUrl: string,
  kind: "svg-use" | "svg-image",
  ctx: InternalContext
): string | null {
  if (isForbiddenUri(rawHref)) return null;
  const trimmed = rawHref.trim();
  if (!trimmed) return "";

  // Internal same-document fragment reference like "#icon-star"
  if (trimmed.startsWith("#")) return trimmed;

  const hashIdx = trimmed.indexOf("#");
  const urlPart = hashIdx >= 0 ? trimmed.slice(0, hashIdx) : trimmed;
  const fragment = hashIdx >= 0 ? trimmed.slice(hashIdx) : "";
  const resolved = resolveUrl(urlPart, baseUrl);
  if (resolved.toLowerCase().startsWith("data:") || resolved.toLowerCase().startsWith("dcast:")) {
    return resolved + fragment;
  }

  const replaced = notifyAsset(ctx, {
    url: resolved,
    kind,
    baseUrl,
  });
  if (replaced !== undefined) {
    return replaced.includes("#") ? replaced : replaced + fragment;
  }
  return resolved + fragment;
}

function resolveSrcsetUrls(
  srcset: string,
  baseUrl: string,
  ctx: InternalContext
): string {
  const parts: string[] = [];
  let i = 0;
  const len = srcset.length;

  while (i < len) {
    while (i < len && /[\s,]/.test(srcset[i]!)) i++;
    if (i >= len) break;

    const urlStart = i;
    while (i < len && !/\s/.test(srcset[i]!)) {
      if (srcset[i] === ",") {
        const peek = srcset.slice(urlStart, i);
        if (!/^data:/i.test(peek)) break;
      }
      i++;
    }
    const rawUrl = srcset.slice(urlStart, i);

    while (i < len && /\s/.test(srcset[i]!)) i++;
    const descStart = i;
    while (i < len && srcset[i] !== ",") i++;
    const desc = srcset.slice(descStart, i).trim();

    if (rawUrl && !isForbiddenUri(rawUrl)) {
      const resolved = resolveUrl(rawUrl, baseUrl);
      const replaced = notifyAsset(ctx, {
        url: resolved,
        kind: "img",
        baseUrl,
      });
      const finalUrl = replaced ?? resolved;
      parts.push(desc ? `${finalUrl} ${desc}` : finalUrl);
    }
  }

  return parts.join(", ");
}

function captureShadowAdoptedSheets(
  shadowRoot: ShadowRoot,
  ctx: InternalContext
): number[] | undefined {
  const adopted = (shadowRoot as ShadowRoot & { adoptedStyleSheets?: CSSStyleSheet[] })
    .adoptedStyleSheets;
  if (!adopted || adopted.length === 0) return undefined;

  const ids: number[] = [];
  for (let i = 0; i < adopted.length; i++) {
    const sheet = adopted[i];
    if (!sheet) continue;
    const { record } = serializeStyleSheet(sheet, ctx.sheetRegistry, {
      baseUrl: ctx.baseUrl,
      adopted: true,
      onAsset: ctx.onAsset,
      augmentPseudoStates: ctx.augmentPseudoStates,
    });
    ids.push(record.id);
    if (!ctx.seenSheetIds.has(record.id)) {
      ctx.seenSheetIds.add(record.id);
      ctx.sheets.push(record);
    }
  }
  return ids.length > 0 ? ids : undefined;
}

function serializeAttributes(
  el: Element,
  tag: string,
  ns: "svg" | "math" | undefined,
  ctx: InternalContext
): { attrs: Record<string, string>; skipChildren: boolean } {
  const attrs: Record<string, string> = {};
  const lowerTag = tag.toLowerCase();
  const isPwd = isPasswordInput(el);
  let skipChildren = false;

  const rawAttrs = el.attributes;
  for (let i = 0; i < rawAttrs.length; i++) {
    const attr = rawAttrs[i]!;
    const name = attr.name;
    const lowerName = name.toLowerCase();

    const sanitized = sanitizeAttribute(lowerTag, name, attr.value, {
      isPassword: isPwd,
    });
    if (sanitized === null) continue;

    // Inline style attribute: rewrite url(...) and sanitize CSS schemes
    if (lowerName === "style") {
      attrs[name] = processCssText(sanitized, ctx.baseUrl, {
        onAsset: ctx.onAsset,
        augmentPseudoStates: false,
      });
      continue;
    }

    // <link rel="stylesheet">
    if (lowerTag === "link" && lowerName === "href") {
      const rel = (el.getAttribute("rel") || "").toLowerCase();
      if (rel.includes("stylesheet")) {
        const inlinedSheetId = ctx.inlinedOwnerNodes.get(el);
        if (inlinedSheetId !== undefined) {
          attrs["data-dc-sheet-id"] = String(inlinedSheetId);
          // Strip href so zero http(s) URLs remain and replay doesn't double-fetch
          continue;
        }
        const resolved = resolveUrl(sanitized, ctx.baseUrl);
        const replaced = notifyAsset(ctx, {
          url: resolved,
          kind: "link",
          baseUrl: ctx.baseUrl,
        });
        attrs[name] = replaced ?? resolved;
        continue;
      }
      // Hyperlink/preload/icon links: preserve non-stylesheet URLs without fetching
      attrs[name] = sanitized;
      continue;
    }

    // SVG <use> / <image> href & xlink:href
    if (
      ns === "svg" &&
      (lowerTag === "use" || lowerTag === "image") &&
      (lowerName === "href" || lowerName === "xlink:href")
    ) {
      const cleaned = resolveSvgFragmentAsset(
        sanitized,
        ctx.baseUrl,
        lowerTag === "use" ? "svg-use" : "svg-image",
        ctx
      );
      if (cleaned !== null) attrs[name] = cleaned;
      continue;
    }

    // <img src> handled with active currentSrc resolution + blob rasterization below
    if (lowerTag === "img" && (lowerName === "src" || lowerName === "srcset")) {
      continue;
    }

    // <video poster>
    if (lowerTag === "video" && lowerName === "poster") {
      const resolved = resolveUrl(sanitized, ctx.baseUrl);
      const replaced = notifyAsset(ctx, {
        url: resolved,
        kind: "poster",
        baseUrl: ctx.baseUrl,
      });
      attrs[name] = replaced ?? resolved;
      continue;
    }

    // <source src / srcset>
    if (lowerTag === "source" && lowerName === "src") {
      const resolved = resolveUrl(sanitized, ctx.baseUrl);
      const replaced = notifyAsset(ctx, {
        url: resolved,
        kind: "source",
        baseUrl: ctx.baseUrl,
      });
      attrs[name] = replaced ?? resolved;
      continue;
    }
    if (lowerTag === "source" && lowerName === "srcset") {
      attrs[name] = resolveSrcsetUrls(sanitized, ctx.baseUrl, ctx);
      continue;
    }

    // <a href>: preserve hyperlink untouched (already sanitized for javascript:/vbscript:)
    attrs[name] = sanitized;
  }

  // Handle <style> elements whose stylesheet rules were captured into frame.sheets
  if (lowerTag === "style") {
    const inlinedSheetId = ctx.inlinedOwnerNodes.get(el);
    if (inlinedSheetId !== undefined) {
      attrs["data-dc-sheet-id"] = String(inlinedSheetId);
      skipChildren = true;
    }
  }

  // Handle <img> active currentSrc resolution and immediate blob: rasterization
  if (lowerTag === "img") {
    const img = el as HTMLImageElement;
    const rawAttrSrc = img.getAttribute("src") || "";
    const activeSrc = img.currentSrc || rawAttrSrc;

    if (activeSrc && !isForbiddenUri(activeSrc)) {
      const resolved = resolveUrl(activeSrc, ctx.baseUrl);
      if (resolved.startsWith("blob:")) {
        const raster = rasterizeBlobImage(img, ctx.doc, ctx.blobCache);
        const replaced = notifyAsset(ctx, {
          url: resolved,
          kind: "blob-image",
          baseUrl: ctx.baseUrl,
          mime: raster?.mime,
          bytes: raster?.bytes,
          dataUrl: raster?.dataUrl,
          width: img.naturalWidth || undefined,
          height: img.naturalHeight || undefined,
        });
        attrs["src"] = replaced ?? raster?.dataUrl ?? resolved;
      } else if (resolved.toLowerCase().startsWith("data:")) {
        attrs["src"] = resolved;
      } else {
        const replaced = notifyAsset(ctx, {
          url: resolved,
          kind: "img",
          baseUrl: ctx.baseUrl,
        });
        attrs["src"] = replaced ?? resolved;
      }
    }
    // If no active currentSrc has resolved yet, preserve sanitized & resolved srcset
    if (!img.currentSrc) {
      const rawSrcset = img.getAttribute("srcset");
      if (rawSrcset) {
        const cleaned = sanitizeAttribute("img", "srcset", rawSrcset);
        if (cleaned) {
          attrs["srcset"] = resolveSrcsetUrls(cleaned, ctx.baseUrl, ctx);
        }
      }
    }
  }

  // Always guarantee masked value attribute for password inputs
  if (isPwd && !("value" in attrs) && el.hasAttribute("value")) {
    attrs["value"] = PASSWORD_MASK;
  }

  return { attrs, skipChildren };
}

function makeElementTuple(
  id: number,
  tag: string,
  attrs: Record<string, string>,
  children: DomNode[],
  ns?: "svg" | "math"
): DomNode {
  const hasAttrs = Object.keys(attrs).length > 0;
  const hasChildren = children.length > 0;
  if (ns) {
    return [id, tag, hasAttrs ? attrs : {}, hasChildren ? children : [], ns];
  }
  if (hasChildren) {
    return [id, tag, hasAttrs ? attrs : {}, children];
  }
  if (hasAttrs) {
    return [id, tag, attrs];
  }
  return [id, tag];
}

function serializeNodeInternal(node: Node, ctx: InternalContext): DomNode | null {
  switch (node.nodeType) {
    case NODE_DOCUMENT_TYPE: {
      const dt = node as DocumentType;
      const id = ctx.nodeRegistry.getOrCreate(node);
      return [id, "#d", dt.name || "html"];
    }

    case NODE_TEXT: {
      const id = ctx.nodeRegistry.getOrCreate(node);
      return [id, "#t", node.nodeValue ?? ""];
    }

    case NODE_COMMENT: {
      if (!ctx.includeComments) return null;
      const id = ctx.nodeRegistry.getOrCreate(node);
      return [id, "#c", node.nodeValue ?? ""];
    }

    case NODE_DOCUMENT: {
      const doc = node as Document;
      const id = ctx.nodeRegistry.bindRoot(doc);
      const children: DomNode[] = [];
      for (let i = 0; i < doc.childNodes.length; i++) {
        const child = serializeNodeInternal(doc.childNodes[i]!, ctx);
        if (child) children.push(child);
      }
      return [id, "#doc", {}, children];
    }

    case NODE_ELEMENT: {
      const el = node as Element & { shadowRoot?: ShadowRoot | null };
      const ns = getElementNamespace(el);
      const tag = ns ? el.localName : el.localName.toLowerCase();

      if (isForbiddenTag(tag)) return null;
      if (isForbiddenMeta(el)) return null;

      const id = ctx.nodeRegistry.getOrCreate(el);
      const { attrs, skipChildren } = serializeAttributes(el, tag, ns, ctx);
      const children: DomNode[] = [];

      // Collect live form state
      const inputState = readInputState(el, id);
      if (inputState) ctx.inputs.push(inputState);

      // Collect Top-Layer state
      if (isModalDialog(el, ctx.modalDialogs)) {
        ctx.topLayer.push({ id, kind: "dialog-modal" });
      } else if (isOpenPopover(el, ctx.openPopovers)) {
        ctx.topLayer.push({ id, kind: "popover" });
      }

      // Capture open ShadowRoot as a `#s` child node
      if (el.shadowRoot && el.shadowRoot.mode === "open") {
        ctx.onShadowRoot?.(el.shadowRoot);
        const sr = el.shadowRoot;
        const srId = ctx.nodeRegistry.getOrCreate(sr);
        const srSheetIds = captureShadowAdoptedSheets(sr, ctx);

        // Also capture <style> sheets inside this shadow root
        if (sr.styleSheets && sr.styleSheets.length > 0) {
          for (let i = 0; i < sr.styleSheets.length; i++) {
            const sheet = sr.styleSheets[i]!;
            const { record, readable } = serializeStyleSheet(
              sheet,
              ctx.sheetRegistry,
              {
                baseUrl: ctx.baseUrl,
                onAsset: ctx.onAsset,
                augmentPseudoStates: ctx.augmentPseudoStates,
              }
            );
            if (!ctx.seenSheetIds.has(record.id)) {
              ctx.seenSheetIds.add(record.id);
              ctx.sheets.push(record);
            }
            if (readable && sheet.ownerNode) {
              ctx.inlinedOwnerNodes.set(sheet.ownerNode, record.id);
            }
          }
        }

        const srChildren: DomNode[] = [];
        for (let i = 0; i < sr.childNodes.length; i++) {
          const child = serializeNodeInternal(sr.childNodes[i]!, ctx);
          if (child) srChildren.push(child);
        }

        const shadowTuple: DomNode = srChildren.length > 0
          ? [srId, "#s", "open", srSheetIds, srChildren]
          : srSheetIds
            ? [srId, "#s", "open", srSheetIds]
            : [srId, "#s", "open"];
        children.push(shadowTuple);
      }

      // Capture same-origin iframe document as a `#f` child node
      if (tag.toLowerCase() === "iframe") {
        try {
          const iframe = el as HTMLIFrameElement;
          const contentDoc = iframe.contentDocument;
          if (contentDoc && contentDoc.documentElement) {
            const frameId = ctx.nodeRegistry.getOrCreate(contentDoc);
            const iframeSnap = serializeFrame(contentDoc, new NodeRegistry(), ctx.sheetRegistry, {
              baseUrl: contentDoc.baseURI || contentDoc.URL || ctx.baseUrl,
              includeComments: ctx.includeComments,
              augmentPseudoStates: ctx.augmentPseudoStates,
              onAsset: ctx.onAsset,
              blobCache: ctx.blobCache,
              modalDialogs: ctx.modalDialogs,
              openPopovers: ctx.openPopovers,
            });
            children.push([frameId, "#f", iframeSnap]);
          }
        } catch {
          // Cross-origin iframe: skip contentDocument safely
        }
      } else if (!skipChildren) {
        for (let i = 0; i < el.childNodes.length; i++) {
          const child = serializeNodeInternal(el.childNodes[i]!, ctx);
          if (child) children.push(child);
        }
      }

      return makeElementTuple(id, tag, attrs, children, ns);
    }

    default:
      return null;
  }
}

/**
 * Serializes a single DOM node (and its subtree) into a `.dcast` v1 `DomNode` tuple.
 */
export function serializeNode(
  nodeInput: Node,
  nodeRegistry: NodeRegistry,
  sheetRegistry: SheetRegistry,
  options?: SerializeOptions
): DomNode | null {
  const doc = nodeInput.ownerDocument || (nodeInput.nodeType === NODE_DOCUMENT ? (nodeInput as Document) : document);
  const ctx: InternalContext = {
    doc,
    baseUrl: options?.baseUrl ?? doc.baseURI ?? doc.URL ?? "",
    includeComments: options?.includeComments ?? false,
    augmentPseudoStates: options?.augmentPseudoStates ?? true,
    onAsset: options?.onAsset,
    blobCache: options?.blobCache ?? new Map(),
    modalDialogs: options?.modalDialogs,
    openPopovers: options?.openPopovers,
    onShadowRoot: options?.onShadowRoot,
    nodeRegistry,
    sheetRegistry,
    sheets: [],
    seenSheetIds: new Set(),
    inlinedOwnerNodes: new Map(),
    inputs: [],
    topLayer: [],
  };
  const node = serializeNodeInternal(nodeInput, ctx);
  if (options?.outSheets && ctx.sheets.length > 0) {
    options.outSheets.push(...ctx.sheets);
  }
  return node;
}

/**
 * Serializes a full Document (DOM + CSSOM + adoptedStyleSheets + Shadow DOM +
 * live input states + Top-Layer states) into a `.dcast` v1 `FrameSnapshot`.
 */
export function serializeFrame(
  doc: Document,
  nodeRegistry: NodeRegistry = new NodeRegistry(),
  sheetRegistry: SheetRegistry = new SheetRegistry(),
  options?: SerializeOptions
): FrameSnapshot {
  const baseUrl = options?.baseUrl ?? doc.baseURI ?? doc.URL ?? "";
  const ctx: InternalContext = {
    doc,
    baseUrl,
    includeComments: options?.includeComments ?? false,
    augmentPseudoStates: options?.augmentPseudoStates ?? true,
    onAsset: options?.onAsset,
    blobCache: options?.blobCache ?? new Map(),
    modalDialogs: options?.modalDialogs,
    openPopovers: options?.openPopovers,
    onShadowRoot: options?.onShadowRoot,
    nodeRegistry,
    sheetRegistry,
    sheets: [],
    seenSheetIds: new Set(),
    inlinedOwnerNodes: new Map(),
    inputs: [],
    topLayer: [],
  };

  // 1. Capture document.styleSheets in cascade order BEFORE traversing DOM
  //    so ownerNode (<link>/<style>) can be marked as inlined.
  if (doc.styleSheets) {
    for (let i = 0; i < doc.styleSheets.length; i++) {
      const sheet = doc.styleSheets[i];
      if (!sheet) continue;
      const { record, readable } = serializeStyleSheet(sheet, sheetRegistry, {
        baseUrl,
        onAsset: ctx.onAsset,
        augmentPseudoStates: ctx.augmentPseudoStates,
      });
      if (!ctx.seenSheetIds.has(record.id)) {
        ctx.seenSheetIds.add(record.id);
        ctx.sheets.push(record);
      }
      if (readable && sheet.ownerNode) {
        ctx.inlinedOwnerNodes.set(sheet.ownerNode, record.id);
      }
    }
  }

  // 2. Capture document.adoptedStyleSheets (constructable stylesheets)
  let adoptedSheetIds: number[] | undefined;
  const docAdopted = (doc as Document & { adoptedStyleSheets?: CSSStyleSheet[] })
    .adoptedStyleSheets;
  if (docAdopted && docAdopted.length > 0) {
    adoptedSheetIds = [];
    for (let i = 0; i < docAdopted.length; i++) {
      const sheet = docAdopted[i];
      if (!sheet) continue;
      const { record } = serializeStyleSheet(sheet, sheetRegistry, {
        baseUrl,
        adopted: true,
        onAsset: ctx.onAsset,
        augmentPseudoStates: ctx.augmentPseudoStates,
      });
      adoptedSheetIds.push(record.id);
      if (!ctx.seenSheetIds.has(record.id)) {
        ctx.seenSheetIds.add(record.id);
        ctx.sheets.push(record);
      }
    }
  }

  // 3. Serialize DOM tree (also collects shadow sheets, inputs, topLayer)
  const tree = serializeNodeInternal(doc, ctx) ?? [0, "#doc", {}, []];

  // 4. Build FrameSnapshot
  const win = doc.defaultView;
  const scrollX = Math.round(win?.scrollX ?? win?.pageXOffset ?? 0);
  const scrollY = Math.round(win?.scrollY ?? win?.pageYOffset ?? 0);

  const snapshot: FrameSnapshot = {
    url: doc.URL || baseUrl || "",
    title: doc.title || "",
    vp: getViewport(doc),
    colorScheme: getColorScheme(doc),
    scroll: [scrollX, scrollY],
    sheets: ctx.sheets,
    tree,
  };

  if (adoptedSheetIds && adoptedSheetIds.length > 0) {
    snapshot.adoptedSheets = adoptedSheetIds;
  }
  if (ctx.inputs.length > 0) {
    snapshot.inputs = ctx.inputs;
  }
  if (ctx.topLayer.length > 0) {
    snapshot.topLayer = ctx.topLayer;
  }

  return snapshot;
}
