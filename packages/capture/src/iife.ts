/**
 * Self-contained browser IIFE entry point exposed as `window.__domcastCapture`.
 * Suitable for direct injection via CDP `Page.addScriptToEvaluateOnNewDocument`
 * and Chrome MV3 Extension content scripts.
 */

export {
  VERSION,
  createCapture,
  serializeFrame,
  serializeNode,
  serializeStyleSheet,
  readStyleSheetCss,
  readInputState,
  collectTopLayer,
  rasterizeBlobImage,
  dataUrlToBytes,
  getElementNamespace,
  getColorScheme,
  getViewport,
  augmentPseudoSelectors,
  augmentSelectorList,
  rewriteCssUrls,
  processCssText,
  PASSWORD_MASK,
  FORBIDDEN_TAGS,
  URI_ATTRS,
  SENSITIVE_HEADERS,
  isForbiddenTag,
  isForbiddenMeta,
  isForbiddenAttr,
  isForbiddenUri,
  isPasswordInput,
  sanitizeUri,
  sanitizeAttribute,
  resolveUrl,
  stripSensitiveHeaders,
  NodeRegistry,
  SheetRegistry,
  buildSelector,
  getAccessibleLabel,
  getHoverChainIds,
  getDeepActiveElementId,
} from "./index.js";
