/**
 * Record-time sanitization matching SCHEMA.md §5.
 * Both record-time (@domcast/capture) and replay-time (Rust + player) enforce these rules.
 */

export const PASSWORD_MASK = "••••";

/** Forbidden element tags dropped with their entire subtree. */
export const FORBIDDEN_TAGS = new Set<string>([
  "script",
  "noscript",
  "object",
  "embed",
  "applet",
  "base",
  "frame",
  "frameset",
]);

/** Attributes whose values are checked for forbidden URI schemes. */
export const URI_ATTRS = new Set<string>([
  "href",
  "src",
  "xlink:href",
  "action",
  "formaction",
  "poster",
  "data",
]);

/** Network headers stripped by default in --trace mode. */
export const SENSITIVE_HEADERS = new Set<string>([
  "authorization",
  "proxy-authorization",
  "cookie",
  "set-cookie",
  "x-api-key",
  "x-auth-token",
]);

const FORBIDDEN_META_HTTP_EQUIV = new Set<string>([
  "refresh",
  "content-security-policy",
]);

/** Strip ASCII whitespace and control chars (C0 + DEL) before checking URI scheme. */
function normalizeSchemeInput(raw: string): string {
  // eslint-disable-next-line no-control-regex
  return raw.replace(/[\u0000-\u0020\u007f]+/g, "").toLowerCase();
}

export function isForbiddenTag(tagName: string): boolean {
  return FORBIDDEN_TAGS.has(tagName.toLowerCase());
}

export function isForbiddenMeta(el: Element): boolean {
  if (el.localName.toLowerCase() !== "meta") return false;
  const httpEquiv = el.getAttribute("http-equiv");
  if (!httpEquiv) return false;
  return FORBIDDEN_META_HTTP_EQUIV.has(httpEquiv.trim().toLowerCase());
}

export function isForbiddenAttr(tagName: string, attrName: string): boolean {
  const lower = attrName.toLowerCase();
  if (lower.startsWith("on")) return true;
  if (lower === "srcdoc" && tagName.toLowerCase() === "iframe") return true;
  return false;
}

export function isForbiddenUri(raw: string): boolean {
  const norm = normalizeSchemeInput(raw);
  return (
    norm.startsWith("javascript:") ||
    norm.startsWith("vbscript:") ||
    norm.startsWith("data:text/html")
  );
}

/**
 * Returns a safe URI string, or null if the URI uses a forbidden scheme.
 */
export function sanitizeUri(raw: string): string | null {
  if (isForbiddenUri(raw)) return null;
  return raw;
}

export function isPasswordInput(el: Element): boolean {
  if (el.localName.toLowerCase() !== "input") return false;
  const type = (el.getAttribute("type") || (el as HTMLInputElement).type || "").toLowerCase();
  return type === "password";
}

/**
 * Sanitizes a single attribute name/value pair for a given element tag.
 * Returns null if the attribute must be stripped completely.
 */
export function sanitizeAttribute(
  tagName: string,
  attrName: string,
  attrValue: string,
  options?: { isPassword?: boolean }
): string | null {
  const lowerTag = tagName.toLowerCase();
  const lowerAttr = attrName.toLowerCase();

  if (isForbiddenAttr(lowerTag, lowerAttr)) {
    return null;
  }

  // Mandatory password masking on value attribute
  if (lowerTag === "input" && lowerAttr === "value" && options?.isPassword) {
    return PASSWORD_MASK;
  }

  // Check URI-bearing attributes for forbidden schemes
  if (URI_ATTRS.has(lowerAttr)) {
    if (isForbiddenUri(attrValue)) {
      return null;
    }
  }

  // Sanitize srcset candidates
  if (lowerAttr === "srcset") {
    const cleaned = sanitizeSrcset(attrValue);
    return cleaned === "" ? null : cleaned;
  }

  return attrValue;
}

function sanitizeSrcset(srcset: string): string {
  const parts: string[] = [];
  let i = 0;
  const len = srcset.length;

  while (i < len) {
    while (i < len && /[\s,]/.test(srcset[i]!)) i++;
    if (i >= len) break;

    // Parse URL (may contain commas in data: URLs)
    const urlStart = i;
    while (i < len && !/\s/.test(srcset[i]!)) {
      if (srcset[i] === ",") {
        const peek = srcset.slice(urlStart, i);
        if (!/^data:/i.test(peek)) break;
      }
      i++;
    }
    const url = srcset.slice(urlStart, i);

    // Parse optional descriptor up to next comma
    while (i < len && /\s/.test(srcset[i]!)) i++;
    const descStart = i;
    while (i < len && srcset[i] !== ",") i++;
    const desc = srcset.slice(descStart, i).trim();

    if (url && !isForbiddenUri(url)) {
      parts.push(desc ? `${url} ${desc}` : url);
    }
  }

  return parts.join(", ");
}

/**
 * Resolves a possibly-relative URL against `baseUrl`.
 * Returns the original string for fragments, data:, blob:, dcast:, or unparseable inputs.
 */
export function resolveUrl(raw: string, baseUrl: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return trimmed;
  if (trimmed.startsWith("#")) return trimmed;
  const lower = trimmed.toLowerCase();
  if (
    lower.startsWith("data:") ||
    lower.startsWith("blob:") ||
    lower.startsWith("dcast:") ||
    lower.startsWith("about:") ||
    lower.startsWith("mailto:") ||
    lower.startsWith("tel:")
  ) {
    return trimmed;
  }
  if (!baseUrl) return trimmed;
  try {
    return new URL(trimmed, baseUrl).href;
  } catch {
    return trimmed;
  }
}

/**
 * Strips sensitive authentication/cookie headers from a header map or Headers object.
 */
export function stripSensitiveHeaders(
  headers?: HeadersInit | Record<string, string>
): Record<string, string> {
  const out: Record<string, string> = {};
  if (!headers) return out;

  if (typeof Headers !== "undefined" && headers instanceof Headers) {
    headers.forEach((value, key) => {
      if (!SENSITIVE_HEADERS.has(key.toLowerCase())) {
        out[key] = value;
      }
    });
    return out;
  }

  if (Array.isArray(headers)) {
    for (const [key, value] of headers) {
      if (!SENSITIVE_HEADERS.has(key.toLowerCase())) {
        out[key] = value;
      }
    }
    return out;
  }

  for (const [key, value] of Object.entries(headers)) {
    if (!SENSITIVE_HEADERS.has(key.toLowerCase())) {
      out[key] = value;
    }
  }
  return out;
}
