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
  // `autofocus` is page behaviour, not state (focus is recorded as ptr focus/fv); `data-dc-s` is
  // the replay's interaction state (see STATE_PSEUDOS), set only from `ptr`.
  return lower.startsWith("on") || lower === "srcdoc" || lower === "autofocus" || lower === "data-dc-s";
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

/** State pseudo-classes and the recorded state they replay from: tokens of the renderer's
 *  `data-dc-s` attribute, which no recording writes (`isForbiddenAttr`), so a recorded `class`
 *  write never clears them; `data-dc-undefined` marks custom elements that were not defined when
 *  recorded. Same specificity as the pseudo-class. */
const STATE_PSEUDOS: Record<string, string> = { defined: ":not([data-dc-undefined])" };
for (const k of ["hover", "active", "focus", "focus-visible", "focus-within"]) STATE_PSEUDOS[k] = `[data-dc-s~=${k}]`;

/** Index just past the string, comment, escape or unquoted `url()` starting at `i`, or `i`. */
function skipToken(css: string, i: number): number {
  const c = css[i];
  if ((c === "u" || c === "U") && /^url\(\s*(?!["'\s])/i.test(css.slice(i, i + 64))) {
    const j = css.indexOf(")", i);
    return j < 0 ? css.length : j + 1;
  }
  if (c === "\\") return i + 2;
  if (c === '"' || c === "'") {
    let j = i + 1;
    while (j < css.length && css[j] !== c) j += css[j] === "\\" ? 2 : 1;
    return j + 1;
  }
  if (c === "/" && css[i + 1] === "*") {
    const j = css.indexOf("*/", i + 2);
    return j < 0 ? css.length : j + 2;
  }
  return i;
}

/**
 * The replay's interaction state is the recorded state, not the viewer's pointer: rewrite
 * `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within` and `:defined` in style-rule
 * selectors onto it. At-rule preludes (`@media (hover:hover)`), declarations, strings, comments
 * and escapes (`.hover\:x`) are left alone, and so are states after a pseudo-element
 * (`::-webkit-scrollbar-thumb:hover`), where a class would invalidate the selector list.
 */
export function mapStatePseudos(css: string): string {
  let out = "";
  let start = 0;
  for (let i = 0; i < css.length; ) {
    const j = skipToken(css, i);
    if (j > i) {
      i = j;
      continue;
    }
    const c = css[i++];
    if (c === "{" || c === ";" || c === "}") {
      const seg = css.slice(start, i);
      out += c !== "{" ? mapGenerics(seg) : seg.trim()[0] !== "@" ? mapSelector(seg) : seg;
      start = i;
    }
  }
  return out + mapGenerics(css.slice(start));
}

/** Strings and `url()`s (kept), or a generic font family keyword. */
const GENERIC = /("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|url\([^)]*\))|(^|[^\w-])((monospace)|sans-serif|serif|cursive|fantasy|system-ui)(?![\w-])/gi;

/**
 * Fonts are recorded state (SCHEMA.md §3.3): a generic family keyword in a declaration resolves
 * first to the recorded browser's face for it, `"dc-<generic>"` in the frame's `fonts` (no
 * `@font-face` can name a generic), then as the viewer's. A `monospace` that is its list's only
 * family stays as it is: CSS sizes such text from the browser's fixed-font size.
 */
function mapGenerics(decl: string): string {
  return decl.replace(GENERIC, (m, keep, pre, g, mono, i: number) =>
    keep || (mono && !/,\s*$/.test(decl.slice(0, i) + pre) && !/^\s*,/.test(decl.slice(i + m.length)))
      ? m
      : `${pre}"dc-${g}",${g}`, // family names match case-insensitively
  );
}

function mapSelector(sel: string): string {
  let out = "";
  let afterPseudoElement = false;
  for (let i = 0; i < sel.length; ) {
    const j = skipToken(sel, i);
    if (j > i) {
      out += sel.slice(i, j);
      i = j;
      continue;
    }
    const c = sel[i];
    if (/[\s,>+~]/.test(c)) afterPseudoElement = false;
    if (c === ":" && sel[i + 1] === ":") {
      afterPseudoElement = true;
      out += "::";
      i += 2;
      continue;
    }
    if (c === ":") {
      const name = /^[\w-]*/.exec(sel.slice(i + 1))![0];
      const to = STATE_PSEUDOS[name.toLowerCase()];
      if (to && !afterPseudoElement) {
        out += to;
        i += 1 + name.length;
        continue;
      }
    }
    out += c;
    i++;
  }
  return out;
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

  out = mapStatePseudos(out);
  // A gutter the page asks for outlives hidden scrollbars (see `barsCss` in the renderer).
  out = out.replace(/scrollbar-gutter\s*:\s*stable[^;}]*/gi, "$&;--dc-sw:auto");

  // One rule for `url(...)` values (quoted or unquoted) and bare `@import "..."` / `@import '...'`:
  // a forbidden URI scheme is blocked, a `dcast://a/<hash>` is resolved.
  const urls = (re: RegExp, open: string, close: string, blocked: string): void => {
    out = out.replace(re, (match, dq?: string, sq?: string, uq?: string) => {
      const raw = (dq ?? sq ?? uq ?? "").trim();
      if (isForbiddenUri(unescapeCss(raw)) || isForbiddenUri(raw)) return blocked;
      const resolved = resolveUrl ? resolveUrl(raw) : raw;
      return resolved !== raw ? `${open}"${resolved.replace(/"/g, '\\"')}"${close}` : match;
    });
  };
  urls(/url\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|([^)'"]*))\s*\)/gi, "url(", ")", 'url("")');
  urls(/@import\s+(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)')/gi, "@import ", "", "/* blocked */");

  // A font source with no bytes (`url("")`: never downloaded when recorded) is no source: WebKit
  // would load the page itself as the font. `local("")` holds its place and names no font.
  out = out.replace(/@font-face[^}]*/gi, (m) => m.replace(/url\(\s*(""|'')?\s*\)(\s*(format|tech)\([^)]*\))*/gi, 'local("")'));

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
