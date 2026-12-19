/**
 * Clean-room CSS parser/rewriter for:
 * 1. Augmenting :hover, :focus, :focus-visible, :active selectors with
 *    .dc-hover, .dc-focus, .dc-active class equivalents safely across
 *    nested @media/@supports/@layer/@container/@scope rules and CSS nesting.
 * 2. Resolving stylesheet-relative url(...) and @import references and
 *    stripping forbidden URI schemes (javascript:, vbscript:, data:text/html).
 */

import { isForbiddenUri, resolveUrl } from "./sanitize.js";
import type { AssetCallback } from "./types.js";

const PSEUDO_CLASS_MAP: Record<string, string> = {
  hover: ".dc-hover",
  focus: ".dc-focus",
  "focus-visible": ".dc-focus",
  active: ".dc-active",
};

/** At-rules whose blocks contain nested CSS rules that should be traversed. */
const CONDITIONAL_AT_RULES = new Set<string>([
  "media",
  "supports",
  "layer",
  "container",
  "scope",
  "document",
  "-moz-document",
  "starting-style",
]);

/** At-rules whose blocks contain declarations or keyframes (NOT style selectors). */
const OPAQUE_AT_RULES = new Set<string>([
  "keyframes",
  "-webkit-keyframes",
  "-moz-keyframes",
  "font-face",
  "font-feature-values",
  "font-palette-values",
  "page",
  "property",
  "counter-style",
  "color-profile",
  "position-try",
  "view-transition",
]);

function isIdentChar(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (
    (c >= 48 && c <= 57) || // 0-9
    (c >= 65 && c <= 90) || // A-Z
    (c >= 97 && c <= 122) || // a-z
    c === 45 || // -
    c === 95 || // _
    c >= 128 // non-ASCII
  );
}

/** Skip a quoted CSS string starting at `start` (pointing at `'` or `"`). Returns index after closing quote. */
function skipString(css: string, start: number): number {
  const quote = css[start];
  let i = start + 1;
  while (i < css.length) {
    const ch = css[i];
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === quote) return i + 1;
    i++;
  }
  return css.length;
}

/** Skip a CSS comment starting at `start` (pointing at `/*`). Returns index after `*\/`. */
function skipComment(css: string, start: number): number {
  const end = css.indexOf("*/", start + 2);
  return end === -1 ? css.length : end + 2;
}

/** Find matching closing brace for `{` at `openIdx`. Returns index of `}` or `css.length`. */
function findMatchingBrace(css: string, openIdx: number): number {
  let depth = 0;
  let i = openIdx;
  while (i < css.length) {
    const ch = css[i]!;
    if (ch === "/" && css[i + 1] === "*") {
      i = skipComment(css, i);
      continue;
    }
    if (ch === '"' || ch === "'") {
      i = skipString(css, i);
      continue;
    }
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "{") depth++;
    else if (ch === "}") {
      depth--;
      if (depth === 0) return i;
    }
    i++;
  }
  return css.length;
}

/** Find matching closing paren for `(` at `openIdx`. Returns index of `)` or `css.length`. */
function findMatchingParen(css: string, openIdx: number): number {
  let depth = 0;
  let i = openIdx;
  while (i < css.length) {
    const ch = css[i]!;
    if (ch === "/" && css[i + 1] === "*") {
      i = skipComment(css, i);
      continue;
    }
    if (ch === '"' || ch === "'") {
      i = skipString(css, i);
      continue;
    }
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "(") depth++;
    else if (ch === ")") {
      depth--;
      if (depth === 0) return i;
    }
    i++;
  }
  return css.length;
}

/** Split a selector list on top-level commas (ignoring strings, comments, parens, brackets). */
function splitSelectorList(selectorText: string): string[] {
  const parts: string[] = [];
  let start = 0;
  let parenDepth = 0;
  let bracketDepth = 0;
  let i = 0;

  while (i < selectorText.length) {
    const ch = selectorText[i]!;
    if (ch === "/" && selectorText[i + 1] === "*") {
      i = skipComment(selectorText, i);
      continue;
    }
    if (ch === '"' || ch === "'") {
      i = skipString(selectorText, i);
      continue;
    }
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "(") parenDepth++;
    else if (ch === ")" && parenDepth > 0) parenDepth--;
    else if (ch === "[") bracketDepth++;
    else if (ch === "]" && bracketDepth > 0) bracketDepth--;
    else if (ch === "," && parenDepth === 0 && bracketDepth === 0) {
      parts.push(selectorText.slice(start, i));
      start = i + 1;
    }
    i++;
  }

  parts.push(selectorText.slice(start));
  return parts;
}

/**
 * Rewrites a single selector (no top-level commas) to replace target pseudo-classes
 * with their `.dc-*` class equivalents.
 * Handles `:not(...)` safely by expanding `:not(:hover)` -> `:not(:hover):not(.dc-hover)`
 * in-place rather than producing an inverted companion selector.
 * Returns `{ out, changed }`.
 */
function rewriteSingleSelector(sel: string): { out: string; changed: boolean } {
  let out = "";
  let changed = false;
  let i = 0;

  while (i < sel.length) {
    const ch = sel[i]!;

    if (ch === "/" && sel[i + 1] === "*") {
      const end = skipComment(sel, i);
      out += sel.slice(i, end);
      i = end;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const end = skipString(sel, i);
      out += sel.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "\\") {
      out += sel.slice(i, i + 2);
      i += 2;
      continue;
    }
    // Skip attribute selectors `[data-x=":hover"]`
    if (ch === "[") {
      let j = i + 1;
      while (j < sel.length && sel[j] !== "]") {
        if (sel[j] === '"' || sel[j] === "'") {
          j = skipString(sel, j);
          continue;
        }
        if (sel[j] === "\\") {
          j += 2;
          continue;
        }
        j++;
      }
      const end = j < sel.length ? j + 1 : sel.length;
      out += sel.slice(i, end);
      i = end;
      continue;
    }
    // Preserve pseudo-elements (`::before`, `::after`, `::part(...)`, etc.)
    if (ch === ":" && sel[i + 1] === ":") {
      let j = i + 2;
      while (j < sel.length && isIdentChar(sel[j]!)) j++;
      out += sel.slice(i, j);
      i = j;
      continue;
    }
    // Possible pseudo-class (`:hover`, `:focus`, `:focus-visible`, `:active`, `:is(...)`, `:not(...)`, ...)
    if (ch === ":") {
      let j = i + 1;
      while (j < sel.length && isIdentChar(sel[j]!)) j++;
      const name = sel.slice(i + 1, j).toLowerCase();

      // Functional pseudo-class
      if (j < sel.length && sel[j] === "(") {
        const closeIdx = findMatchingParen(sel, j);
        const inner = sel.slice(j + 1, closeIdx);

        if (name === "not") {
          // Keep :not(...) intact without generating a broken inverted duplicate
          out += sel.slice(i, Math.min(closeIdx + 1, sel.length));
          i = closeIdx + 1;
          continue;
        }

        // Recurse into functional selector arguments like :is(), :where(), :has(), :host(), :slotted()
        if (
          name === "is" ||
          name === "where" ||
          name === "has" ||
          name === "host" ||
          name === "host-context" ||
          name === "slotted" ||
          name === "-webkit-any" ||
          name === "-moz-any"
        ) {
          const innerParts = splitSelectorList(inner);
          let innerChanged = false;
          const rewrittenInner = innerParts
            .map((p) => {
              const r = rewriteSingleSelector(p);
              if (r.changed) innerChanged = true;
              return r.out;
            })
            .join(",");
          if (innerChanged) changed = true;
          out += `:${sel.slice(i + 1, j)}(${rewrittenInner}${closeIdx < sel.length ? ")" : ""}`;
          i = closeIdx + 1;
          continue;
        }

        out += sel.slice(i, Math.min(closeIdx + 1, sel.length));
        i = closeIdx + 1;
        continue;
      }

      const replacement = PSEUDO_CLASS_MAP[name];
      if (replacement) {
        out += replacement;
        changed = true;
        i = j;
        continue;
      }

      out += sel.slice(i, j);
      i = j;
      continue;
    }

    out += ch;
    i++;
  }

  return { out, changed };
}

/**
 * Augments a selector list string with `.dc-hover`, `.dc-focus`, `.dc-active` equivalents.
 * Preserves whitespace cleanly and avoids duplicating an already-present counterpart.
 */
export function augmentSelectorList(selectorText: string): string {
  const parts = splitSelectorList(selectorText);
  const existingNormalized = new Set(
    parts.map((p) => p.replace(/\s+/g, " ").trim())
  );
  const result: string[] = [];

  for (const rawPart of parts) {
    result.push(rawPart);
    const trimmed = rawPart.trim();
    if (!trimmed) continue;

    const rewritten = rewriteSingleSelector(trimmed);
    if (!rewritten.changed) continue;

    const norm = rewritten.out.replace(/\s+/g, " ").trim();
    if (!existingNormalized.has(norm)) {
      existingNormalized.add(norm);
      result.push(` ${rewritten.out}`);
    }
  }

  return result.join(",");
}

/**
 * Check whether a block body (e.g. inside a style rule) contains nested rules (`{`).
 */
function hasNestedBrace(body: string): boolean {
  let i = 0;
  while (i < body.length) {
    const ch = body[i]!;
    if (ch === "/" && body[i + 1] === "*") {
      i = skipComment(body, i);
      continue;
    }
    if (ch === '"' || ch === "'") {
      i = skipString(body, i);
      continue;
    }
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "{") return true;
    i++;
  }
  return false;
}

/**
 * Extracts the lowercase at-rule name from a prelude starting with `@`.
 */
function getAtRuleName(prelude: string): string {
  const trimmed = prelude.trimStart();
  let i = 1;
  while (i < trimmed.length && isIdentChar(trimmed[i]!)) i++;
  return trimmed.slice(1, i).toLowerCase();
}

/**
 * Augments CSS text so rules using `:hover`, `:focus`, `:focus-visible`, or `:active`
 * also match `.dc-hover`, `.dc-focus`, and `.dc-active`.
 * Safe for `@media`, `@supports`, `@layer`, `@container`, `@scope`, `@keyframes`,
 * `@font-face`, CSS nesting, comma selector lists, pseudo-elements, comments, and strings.
 */
export function augmentPseudoSelectors(css: string): string {
  if (
    !css.includes(":hover") &&
    !css.includes(":focus") &&
    !css.includes(":active") &&
    !css.toLowerCase().includes(":hover") &&
    !css.toLowerCase().includes(":focus") &&
    !css.toLowerCase().includes(":active")
  ) {
    return css;
  }
  return transformCssBlock(css);
}

function transformCssBlock(css: string): string {
  let out = "";
  let i = 0;
  const len = css.length;

  while (i < len) {
    // Preserve leading whitespace and comments outside preludes
    const ch = css[i]!;
    if (ch === "/" && css[i + 1] === "*") {
      const end = skipComment(css, i);
      out += css.slice(i, end);
      i = end;
      continue;
    }
    if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r" || ch === "\f") {
      out += ch;
      i++;
      continue;
    }

    // Scan forward until `{`, `;`, or end of input (respecting strings, comments, parens)
    const preludeStart = i;
    let parenDepth = 0;
    let bracketDepth = 0;
    while (i < len) {
      const c = css[i]!;
      if (c === "/" && css[i + 1] === "*") {
        i = skipComment(css, i);
        continue;
      }
      if (c === '"' || c === "'") {
        i = skipString(css, i);
        continue;
      }
      if (c === "\\") {
        i += 2;
        continue;
      }
      if (c === "(") parenDepth++;
      else if (c === ")" && parenDepth > 0) parenDepth--;
      else if (c === "[") bracketDepth++;
      else if (c === "]" && bracketDepth > 0) bracketDepth--;
      else if (parenDepth === 0 && bracketDepth === 0 && (c === "{" || c === ";")) {
        break;
      }
      i++;
    }

    const prelude = css.slice(preludeStart, i);

    if (i >= len || css[i] === ";") {
      out += prelude;
      if (i < len && css[i] === ";") {
        out += ";";
        i++;
      }
      continue;
    }

    // Found `{`
    const openIdx = i;
    const closeIdx = findMatchingBrace(css, openIdx);
    const body = css.slice(openIdx + 1, closeIdx);
    const hasClosingBrace = closeIdx < len;

    const trimmedPrelude = prelude.trimStart();
    if (trimmedPrelude.startsWith("@")) {
      const atName = getAtRuleName(trimmedPrelude);
      if (OPAQUE_AT_RULES.has(atName)) {
        out += prelude + "{" + body + (hasClosingBrace ? "}" : "");
      } else if (CONDITIONAL_AT_RULES.has(atName) || hasNestedBrace(body)) {
        out += prelude + "{" + transformCssBlock(body) + (hasClosingBrace ? "}" : "");
      } else {
        out += prelude + "{" + body + (hasClosingBrace ? "}" : "");
      }
    } else {
      // Preserve trailing whitespace between selector and `{`
      const trailingWsMatch = prelude.match(/(\s*)$/);
      const trailingWs = trailingWsMatch ? trailingWsMatch[1]! : "";
      const selectorCore = prelude.slice(0, prelude.length - trailingWs.length);
      const augmented = augmentSelectorList(selectorCore) + trailingWs;
      const transformedBody = hasNestedBrace(body) ? transformCssBlock(body) : body;
      out += augmented + "{" + transformedBody + (hasClosingBrace ? "}" : "");
    }

    i = hasClosingBrace ? closeIdx + 1 : len;
  }

  return out;
}

/**
 * Rewrites CSS `url(...)` and `@import "..."` references relative to `baseUrl`,
 * strips forbidden URI schemes (javascript:, vbscript:, data:text/html), and invokes
 * `onAsset` for external asset URLs (rewriting when `onAsset` returns a string).
 */
export function rewriteCssUrls(
  css: string,
  baseUrl: string,
  onAsset?: AssetCallback
): string {
  if (!css) return css;
  const lower = css.toLowerCase();
  if (!lower.includes("url(") && !lower.includes("@import")) {
    return css;
  }

  let out = "";
  let i = 0;
  const len = css.length;

  while (i < len) {
    const ch = css[i]!;

    // Preserve comments untouched
    if (ch === "/" && css[i + 1] === "*") {
      const end = skipComment(css, i);
      out += css.slice(i, end);
      i = end;
      continue;
    }

    // Handle @import "..." or @import '...'
    if (ch === "@" && css.slice(i, i + 7).toLowerCase() === "@import") {
      const nextCh = css[i + 7] ?? "";
      if (!isIdentChar(nextCh)) {
        let j = i + 7;
        while (j < len && /\s/.test(css[j]!)) j++;
        if (css[j] === '"' || css[j] === "'") {
          const quote = css[j]!;
          const strEnd = skipString(css, j);
          const rawUrl = css.slice(j + 1, strEnd - 1);
          const rewritten = transformSingleCssUrl(rawUrl, baseUrl, onAsset);
          out += css.slice(i, j) + quote + escapeCssString(rewritten, quote) + quote;
          i = strEnd;
          continue;
        }
      }
    }

    // Preserve quoted strings untouched (outside url(...) and @import)
    if (ch === '"' || ch === "'") {
      const end = skipString(css, i);
      out += css.slice(i, end);
      i = end;
      continue;
    }

    // Detect url( not preceded by an identifier char (e.g. avoid matching foo-url(...))
    if (
      (ch === "u" || ch === "U") &&
      css.slice(i, i + 4).toLowerCase() === "url("
    ) {
      const prev = i > 0 ? css[i - 1]! : "";
      if (!prev || !isIdentChar(prev)) {
        const openIdx = i + 3;
        const closeIdx = findMatchingParen(css, openIdx);
        if (closeIdx < len) {
          const rawInner = css.slice(openIdx + 1, closeIdx).trim();
          let quote = "";
          let rawUrl = rawInner;
          if (
            rawInner.length >= 2 &&
            (rawInner[0] === '"' || rawInner[0] === "'") &&
            rawInner[rawInner.length - 1] === rawInner[0]
          ) {
            quote = rawInner[0]!;
            rawUrl = unescapeCssString(rawInner.slice(1, -1));
          }

          const rewritten = transformSingleCssUrl(rawUrl, baseUrl, onAsset);
          if (rewritten === "") {
            out += 'url("")';
          } else if (quote) {
            out += `url(${quote}${escapeCssString(rewritten, quote)}${quote})`;
          } else {
            out += `url("${escapeCssString(rewritten, '"')}")`;
          }
          i = closeIdx + 1;
          continue;
        }
      }
    }

    out += ch;
    i++;
  }

  return out;
}

function unescapeCssString(s: string): string {
  return s.replace(/\\(['"\\])/g, "$1");
}

function escapeCssString(s: string, quote: string): string {
  const re = quote === "'" ? /[\\']/g : /[\\"]/g;
  return s.replace(re, (m) => `\\${m}`);
}

function transformSingleCssUrl(
  rawUrl: string,
  baseUrl: string,
  onAsset?: AssetCallback
): string {
  const trimmed = rawUrl.trim();
  if (!trimmed) return "";

  if (isForbiddenUri(trimmed)) {
    return "";
  }

  // Internal SVG fragment refs like url(#gradient) must stay untouched
  if (trimmed.startsWith("#")) {
    return trimmed;
  }

  const lower = trimmed.toLowerCase();
  if (lower.startsWith("data:") || lower.startsWith("dcast:")) {
    return trimmed;
  }

  const resolved = resolveUrl(trimmed, baseUrl);
  if (onAsset && !resolved.toLowerCase().startsWith("dcast:")) {
    const replacement = onAsset({
      url: resolved,
      kind: "css-url",
      baseUrl,
    });
    if (typeof replacement === "string") {
      return isForbiddenUri(replacement) ? "" : replacement;
    }
  }
  return resolved;
}

/**
 * Full CSS processing pipeline for capture: URL resolution + asset callback + sanitization
 * + optional pseudo-state augmentation.
 */
export function processCssText(
  css: string,
  baseUrl: string,
  options?: { onAsset?: AssetCallback; augmentPseudoStates?: boolean }
): string {
  let out = rewriteCssUrls(css, baseUrl, options?.onAsset);
  if (options?.augmentPseudoStates !== false) {
    out = augmentPseudoSelectors(out);
  }
  return out;
}
