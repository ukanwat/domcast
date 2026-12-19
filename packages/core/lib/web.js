import initWasm, * as wasm from "../dist/core.js";
import { createCore } from "./api.js";

let ready;
/**
 * Loads the core module (done automatically on first call). Pass a URL, Response, bytes,
 * or WebAssembly.Module to load `core_bg.wasm` from somewhere other than next to this file.
 */
export function init(source) {
  ready ??= initWasm({ module_or_path: source ?? new URL("../dist/core_bg.wasm", import.meta.url) }).then(
    () => wasm,
  );
  return ready;
}

export const {
  decode, encode, inspect, search, diff, patch, redactPii, verifyNoPii,
  edit, trim, cut, speed, compressIdle, concat, verify,
} = createCore(init);
