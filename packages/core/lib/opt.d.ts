/**
 * @domcast/core/opt: `domcast opt` (asset GC/dedup, WebP transcoding, font subsetting,
 * keyframe rebalancing). A separate, larger wasm module, loaded only when imported.
 */
import type { Bytes, Output } from "./index.js";

export interface OptOptions {
  /** `--webp-quality` (default 82). */
  webpQuality?: number;
  /** `--keyframe-every` in ms (default 5000; 0 disables). */
  keyframeEvery?: number;
  /** `false` = `--no-fonts`. */
  subsetFonts?: boolean;
  /** `false` = `--no-webp`. */
  webp?: boolean;
  /** `--strip-provenance`: drop `origUrl` from the asset table. */
  stripProvenance?: boolean;
}

/** `domcast opt --json` `stats`. */
export interface OptimizeStats {
  assets_before: number;
  assets_after: number;
  asset_bytes_before: number;
  asset_bytes_after: number;
  deduped_assets: number;
  gc_removed_assets: number;
  webp_converted: number;
  webp_bytes_saved: number;
  fonts_subsetted: number;
  font_bytes_saved: number;
  font_faces_pruned: number;
  keyframes_inserted: number;
}

/** Loads the opt wasm module (automatic on first use); `source` as in the core `init`. */
export function init(source?: string | URL | Response | BufferSource | WebAssembly.Module): Promise<unknown>;
/** `domcast opt`. */
export function opt(bytes: Bytes, options?: OptOptions): Promise<Output<OptimizeStats>>;
