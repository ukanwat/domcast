/**
 * @domcast/capture — Zero-dependency DOM, CSSOM, Shadow DOM, and interaction capture engine.
 */

export const VERSION = "1.0.0";

export { createCapture } from "./recorder.js";
export {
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
} from "./serialize.js";
export {
  augmentPseudoSelectors,
  augmentSelectorList,
  rewriteCssUrls,
  processCssText,
} from "./css.js";
export {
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
} from "./sanitize.js";
export { NodeRegistry, SheetRegistry } from "./registry.js";
export {
  buildSelector,
  getAccessibleLabel,
  getHoverChainIds,
  getDeepActiveElementId,
} from "./selector.js";

export type {
  DcastDocument,
  DcastMeta,
  AssetEntry,
  AudioTrack,
  DomNode,
  StyleSheetRecord,
  InputState,
  TopLayerState,
  FrameSnapshot,
  KfPayload,
  MutAddEntry,
  MutPayload,
  CssPayload,
  InpPayload,
  ScrPayload,
  PtrPayload,
  SelPayload,
  VpPayload,
  CanPayload,
  TilePayload,
  MediaPayload,
  NavPayload,
  LogPayload,
  NetPayload,
  MarkPayload,
  DcastEvent,
  AssetKind,
  AssetHint,
  AssetCallback,
  SerializeOptions,
  CaptureOptions,
  CaptureController,
  DomcastBridgeWindow,
} from "./types.js";
