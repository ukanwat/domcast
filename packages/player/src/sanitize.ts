import type { DomNode } from "./types";

/** Hard CSP injected into every replay iframe document (SCHEMA.md §5). */
export const CSP_POLICY =
  "default-src 'none'; style-src 'unsafe-inline' blob: data:; img-src blob: data:; font-src blob: data:; media-src blob: data:;";

/** Strict iframe sandbox attribute: NEVER allow-scripts, allow-forms, allow-popups, or allow-top-navigation. */
export const SANDBOX_ATTR = "allow-same-origin";

/** Prefix for `.dcast` internal asset URLs. */
export const DCAST_ASSET_PREFIX = "dcast://a/";

/** Forbidden element tags dropped with entire subtree (SCHEMA.md §5). */
export const FORBIDDEN_TAGS = new Set([
  "script",
  "noscript",
  "object",
  "embed",
  "applet",
  "base",
  "frame",
  "frameset",
]);

/** Attributes whose values hold URIs that must be scheme-checked & asset-resolved. */
export const URI_ATTRS = new Set([
  "href",
  "src",
  "xlink:href",
  "action",
  "formaction",
  "poster",
  "data",
  "background",
]);

const FORBIDDEN_HTTP_EQUIV = new Set(["refresh", "content-security-policy"]);

/** Remove ASCII whitespace & control characters to defeat obfuscated URI schemes. */
function normalizeForSchemeCheck(raw: string): string {
  return raw.replace(/[\x00-\x20\x7f]+/g, "").toLowerCase();
}

/** Decode CSS hex/character escapes (e.g. `\6a avascript:`) for scheme inspection. */
function unescapeCss(raw: string): string {
  return raw.replace(/\\([0-9a-fA-F]{1,6})[\x20\t\r\n\f]?|\\(.)/g, (_, hex: string, ch: string) => {
    if (hex) {
      const code = parseInt(hex, 16);
      if (code === 0 || code > 0x10ffff) return "\ufffd";
      return String.fromCodePoint(code);
    }
    return ch;
  });
}

export function isForbiddenTag(tag: string): boolean {
  return FORBIDDEN_TAGS.has(tag.toLowerCase());
}

export function isForbiddenMeta(attrs?: Record<string, string>): boolean {
  if (!attrs) return false;
  for (const [k, v] of Object.entries(attrs)) {
    if (k.toLowerCase() === "http-equiv") {
      if (FORBIDDEN_HTTP_EQUIV.has(v.trim().toLowerCase())) return true;
    }
  }
  return false;
}

export function isForbiddenAttr(name: string): boolean {
  const lower = name.toLowerCase();
  return lower.startsWith("on") || lower === "srcdoc";
}

export function isForbiddenUri(value: string): boolean {
  const norm = normalizeForSchemeCheck(value);
  return (
    norm.startsWith("javascript:") ||
    norm.startsWith("vbscript:") ||
    norm.startsWith("data:text/html") ||
    norm.startsWith("data:application/xhtml+xml")
  );
}

export function isForbiddenNode(node: DomNode): boolean {
  const tag = node[1];
  if (tag.startsWith("#")) return false;
  if (isForbiddenTag(tag)) return true;
  if (tag.toLowerCase() === "meta" && isForbiddenMeta(node[2] as Record<string, string> | undefined)) {
    return true;
  }
  return false;
}

/** The `text/css` asset a stylesheet text value refers to, if the whole value is
 *  `dcast://a/<hash>` (SCHEMA.md §3.1). */
export function sheetTextRef(v: string): string | null {
  const m = /^dcast:\/\/a\/([0-9a-f]{16,64})$/.exec(v);
  return m ? m[1] : null;
}

/** Resolve `dcast://a/<hash>` to its `blob:` URL if present in the asset map. */
export function resolveAssetUrl(url: string, assets: Map<string, string>): string {
  const trimmed = url.trim();
  if (trimmed.startsWith(DCAST_ASSET_PREFIX)) {
    const hash = trimmed.slice(DCAST_ASSET_PREFIX.length);
    return assets.get(hash) ?? trimmed;
  }
  return url;
}

/**
 * Sanitize a `srcset` attribute value without breaking commas inside `data:` URIs.
 * Drops forbidden URI candidates and resolves `dcast://a/<hash>`.
 */
function sanitizeSrcset(value: string, resolveUrl?: (u: string) => string): string {
  const out: string[] = [];
  let i = 0;
  const n = value.length;
  while (i < n) {
    while (i < n && /[\s,]/.test(value[i])) i++;
    if (i >= n) break;
    // Read URL token (up to whitespace; handle data: URIs containing commas)
    let urlStart = i;
    while (i < n && !/\s/.test(value[i])) {
      if (value[i] === "," && !value.slice(urlStart, i).toLowerCase().startsWith("data:")) {
        break;
      }
      i++;
    }
    const rawUrl = value.slice(urlStart, i);
    // Read optional descriptor until next comma
    while (i < n && /\s/.test(value[i])) i++;
    let desc = "";
    if (i < n && value[i] !== ",") {
      const dStart = i;
      while (i < n && value[i] !== ",") i++;
      desc = value.slice(dStart, i).trim();
    }
    if (i < n && value[i] === ",") i++;
    if (!rawUrl || isForbiddenUri(rawUrl)) continue;
    const resolved = resolveUrl ? resolveUrl(rawUrl) : rawUrl;
    out.push(desc ? `${resolved} ${desc}` : resolved);
  }
  return out.join(", ");
}

/**
 * Sanitize CSS text:
 * - Blocks `javascript:`, `vbscript:`, `data:text/html` (including CSS-escaped variants) inside `url(...)` and `@import`
 * - Rewrites `dcast://a/<hash>` inside `url(...)` using `resolveUrl`
 * - Strips legacy script-execution CSS vectors (`expression(`, `-moz-binding`, `behavior:`)
 * - Strips `</style` breakout attempts
 */
export function sanitizeCss(
  css: string,
  resolveUrl?: (url: string) => string,
): string {
  if (!css) return "";
  let out = css.replace(/<\/style/gi, "<\\/style");

  // Custom-element definedness is recorded as state (`data-dc-undefined` marks elements whose
  // tag was not defined when recorded). Replays run no scripts, so map `:defined` onto it.
  out = out
    .replace(/:not\(\s*:defined\s*\)/gi, "[data-dc-undefined]")
    .replace(/:defined\b/gi, ":not([data-dc-undefined])");

  // Neutralize url(...) values (quoted or unquoted)
  out = out.replace(
    /url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)/gi,
    (_match, dq: string | undefined, sq: string | undefined, uq: string | undefined) => {
      const raw = (dq ?? sq ?? uq ?? "").trim();
      const unescaped = unescapeCss(raw);
      if (isForbiddenUri(unescaped) || isForbiddenUri(raw)) {
        return 'url("")';
      }
      if (resolveUrl) {
        const resolved = resolveUrl(raw);
        if (resolved !== raw) {
          return `url("${resolved.replace(/"/g, '\\"')}")`;
        }
      }
      return _match;
    },
  );

  // Neutralize bare `@import "..."` / `@import '...'` with forbidden URI schemes
  out = out.replace(
    /@import\s+(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)')/gi,
    (match, dq: string | undefined, sq: string | undefined) => {
      const raw = (dq ?? sq ?? "").trim();
      const unescaped = unescapeCss(raw);
      if (isForbiddenUri(unescaped) || isForbiddenUri(raw)) {
        return '/* blocked */';
      }
      if (resolveUrl) {
        const resolved = resolveUrl(raw);
        if (resolved !== raw) {
          return `@import "${resolved.replace(/"/g, '\\"')}"`;
        }
      }
      return match;
    },
  );

  // Neutralize legacy CSS script execution sinks
  out = out.replace(/expression\s*\(/gi, "dc-blocked(");
  out = out.replace(/(-moz-binding|behavior)\s*:/gi, "/* blocked */ --dc-blocked:");

  return out;
}

/**
 * Validate and sanitize a single attribute name/value pair for a given element tag.
 * Returns `null` if the attribute MUST be dropped.
 */
export function sanitizeAttrValue(
  tag: string,
  name: string,
  value: string,
  resolveUrl?: (url: string) => string,
): string | null {
  const lower = name.toLowerCase();
  if (isForbiddenAttr(lower)) return null;

  const lowerTag = tag.toLowerCase();

  // Never allow <meta http-equiv="refresh|content-security-policy">
  if (lowerTag === "meta" && lower === "http-equiv") {
    if (FORBIDDEN_HTTP_EQUIV.has(value.trim().toLowerCase())) return null;
  }

  // Recorded <iframe> must stay sandboxed and never load external src/srcdoc
  if (lowerTag === "iframe") {
    if (lower === "src" || lower === "srcdoc") return null;
    if (lower === "sandbox") return SANDBOX_ATTR;
  }

  if (lower === "style") {
    return sanitizeCss(value, resolveUrl);
  }

  if (lower === "srcset") {
    return sanitizeSrcset(value, resolveUrl);
  }

  if (URI_ATTRS.has(lower)) {
    if (isForbiddenUri(value)) return null;
    return resolveUrl ? resolveUrl(value) : value;
  }

  // Strip embedded `dcast://a/` in any other harmless attr? Keep verbatim for non-URI attrs.
  return value;
}
