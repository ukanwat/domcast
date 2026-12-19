import type {
  DcastEvent,
  DomNode,
  FrameSnapshot,
  StyleSheetRecord,
} from "@domcast/capture";

export type AssetLookup = (absUrl: string) => string | undefined;

const DIRECT_URL_ATTRS = new Set(["src", "poster", "xlink:href"]);

export function resolveHttpUrl(raw: string, baseUrl?: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (
    trimmed.startsWith("dcast://") ||
    trimmed.startsWith("data:") ||
    trimmed.startsWith("blob:") ||
    trimmed.startsWith("#") ||
    trimmed.startsWith("javascript:") ||
    trimmed.startsWith("vbscript:") ||
    trimmed.startsWith("mailto:")
  ) {
    return null;
  }
  try {
    const resolved = baseUrl ? new URL(trimmed, baseUrl) : new URL(trimmed);
    if (resolved.protocol !== "http:" && resolved.protocol !== "https:") {
      return null;
    }
    return resolved.href;
  } catch {
    return null;
  }
}

function lookupUrl(
  raw: string,
  baseUrl: string | undefined,
  lookup: AssetLookup,
): string | null {
  const abs = resolveHttpUrl(raw, baseUrl);
  if (!abs) return null;
  const hit = lookup(abs);
  if (hit) return `dcast://a/${hit}`;
  // Fallback: strip URL hash fragment when matching subresources
  const hashIdx = abs.indexOf("#");
  if (hashIdx !== -1) {
    const base = abs.slice(0, hashIdx);
    const fragment = abs.slice(hashIdx);
    const baseHit = lookup(base);
    if (baseHit) return `dcast://a/${baseHit}${fragment}`;
  }
  return null;
}

export function rewriteCssUrls(
  css: string,
  baseUrl: string | undefined,
  lookup: AssetLookup,
): string {
  return css.replace(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi, (full, quote, raw) => {
    const replaced = lookupUrl(String(raw), baseUrl, lookup);
    if (!replaced) return full;
    const q = quote || "";
    return `url(${q}${replaced}${q})`;
  });
}

export function rewriteSrcset(
  srcset: string,
  baseUrl: string | undefined,
  lookup: AssetLookup,
): string {
  return srcset
    .split(",")
    .map((part) => {
      const trimmed = part.trim();
      if (!trimmed) return part;
      const wsIdx = trimmed.search(/\s/);
      const urlPart = wsIdx === -1 ? trimmed : trimmed.slice(0, wsIdx);
      const descriptor = wsIdx === -1 ? "" : trimmed.slice(wsIdx);
      const replaced = lookupUrl(urlPart, baseUrl, lookup);
      return replaced ? `${replaced}${descriptor}` : trimmed;
    })
    .join(", ");
}

function shouldRewriteHref(tag: string, attrs: Record<string, string>): boolean {
  const lowerTag = tag.toLowerCase();
  if (lowerTag === "image" || lowerTag === "use") return true;
  if (lowerTag === "link") {
    const rel = (attrs.rel ?? attrs.REL ?? "").toLowerCase();
    return (
      rel.includes("stylesheet") ||
      rel.includes("icon") ||
      rel.includes("preload") ||
      rel.includes("apple-touch-icon")
    );
  }
  return false;
}

function rewriteAttrs(
  tag: string,
  attrs: Record<string, string> | undefined,
  baseUrl: string | undefined,
  lookup: AssetLookup,
): Record<string, string> | undefined {
  if (!attrs) return undefined;
  let changed = false;
  const out: Record<string, string> = {};

  for (const [k, v] of Object.entries(attrs)) {
    const lowerKey = k.toLowerCase();
    let next = v;
    if (DIRECT_URL_ATTRS.has(lowerKey)) {
      next = lookupUrl(v, baseUrl, lookup) ?? v;
    } else if (lowerKey === "href" && shouldRewriteHref(tag, attrs)) {
      next = lookupUrl(v, baseUrl, lookup) ?? v;
    } else if (lowerKey === "srcset") {
      next = rewriteSrcset(v, baseUrl, lookup);
    } else if (lowerKey === "style") {
      next = rewriteCssUrls(v, baseUrl, lookup);
    }
    if (next !== v) changed = true;
    out[k] = next;
  }

  return changed ? out : attrs;
}

function rewriteNode(
  node: DomNode,
  baseUrl: string | undefined,
  lookup: AssetLookup,
): DomNode {
  const tag = node[1];
  if (tag === "#d" || tag === "#t" || tag === "#c") return node;
  if (tag === "#s") {
    const [id, , mode, sheets, children] = node as [
      number,
      "#s",
      "open" | "closed",
      number[]?,
      DomNode[]?,
    ];
    const nextChildren = children?.map((c) => rewriteNode(c, baseUrl, lookup));
    return [id, "#s", mode, sheets, nextChildren];
  }
  if (tag === "#f") {
    const [id, , frame] = node as [number, "#f", FrameSnapshot];
    return [id, "#f", rewriteFrame(frame, lookup)];
  }
  const [id, elTag, attrs, children, ns] = node as [
    number,
    string,
    Record<string, string>?,
    DomNode[]?,
    ("svg" | "math")?,
  ];
  const nextAttrs = rewriteAttrs(elTag, attrs, baseUrl, lookup);
  const nextChildren = children?.map((c) => rewriteNode(c, baseUrl, lookup));
  if (ns !== undefined) return [id, elTag, nextAttrs, nextChildren, ns];
  if (nextChildren !== undefined) return [id, elTag, nextAttrs, nextChildren];
  if (nextAttrs !== undefined) return [id, elTag, nextAttrs];
  return [id, elTag];
}

function rewriteSheets(
  sheets: StyleSheetRecord[],
  baseUrl: string | undefined,
  lookup: AssetLookup,
): StyleSheetRecord[] {
  return sheets.map((sheet) => ({
    ...sheet,
    css: rewriteCssUrls(sheet.css, baseUrl, lookup),
  }));
}

function rewriteFrame(frame: FrameSnapshot, lookup: AssetLookup): FrameSnapshot {
  const baseUrl = frame.url || undefined;
  return {
    ...frame,
    sheets: rewriteSheets(frame.sheets, baseUrl, lookup),
    tree: rewriteNode(frame.tree, baseUrl, lookup),
  };
}

/**
 * Rewrite all known external asset subresource URLs inside DOM nodes, attributes,
 * and CSSOM rules to `dcast://a/<hash>`. Hyperlink `<a href>` values are preserved.
 */
export function rewriteEventsAssets(
  events: DcastEvent[],
  lookup: AssetLookup,
): DcastEvent[] {
  const epochBaseUrl = new Map<number, string>();

  return events.map((ev) => {
    const [t, code, payload] = ev;
    if (code === "nav") {
      if (payload.url) epochBaseUrl.set(payload.epoch, payload.url);
      return ev;
    }
    if (code === "kf") {
      if (payload.frame.url) epochBaseUrl.set(payload.epoch, payload.frame.url);
      return [t, "kf", { ...payload, frame: rewriteFrame(payload.frame, lookup) }];
    }
    if (code === "mut") {
      const baseUrl = epochBaseUrl.get(payload.epoch);
      const add = payload.add?.map((entry) => ({
        ...entry,
        n: rewriteNode(entry.n, baseUrl, lookup),
      }));
      const attr = payload.attr?.map(([id, name, val]): [number, string, string | null] => {
        if (val === null) return [id, name, null];
        const lower = name.toLowerCase();
        if (DIRECT_URL_ATTRS.has(lower)) {
          return [id, name, lookupUrl(val, baseUrl, lookup) ?? val];
        }
        if (lower === "srcset") {
          return [id, name, rewriteSrcset(val, baseUrl, lookup)];
        }
        if (lower === "style") {
          return [id, name, rewriteCssUrls(val, baseUrl, lookup)];
        }
        return [id, name, val];
      });
      return [
        t,
        "mut",
        {
          ...payload,
          ...(add !== undefined ? { add } : {}),
          ...(attr !== undefined ? { attr } : {}),
        },
      ];
    }
    if (code === "css") {
      const baseUrl = epochBaseUrl.get(payload.epoch);
      return [
        t,
        "css",
        {
          ...payload,
          ...(payload.css !== undefined
            ? { css: rewriteCssUrls(payload.css, baseUrl, lookup) }
            : {}),
          ...(payload.rule !== undefined
            ? { rule: rewriteCssUrls(payload.rule, baseUrl, lookup) }
            : {}),
        },
      ];
    }
    return ev;
  });
}
