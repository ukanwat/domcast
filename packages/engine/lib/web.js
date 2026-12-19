import initWasm, * as wasm from "../dist/engine.js";
import { createEngine } from "./api.js";

let ready;
/**
 * Loads the engine module (done automatically on first call). Pass a URL, Response, bytes or
 * WebAssembly.Module to load `engine_bg.wasm` from somewhere other than next to this file.
 */
export function init(source) {
  ready ??= initWasm({ module_or_path: source ?? new URL("../dist/engine_bg.wasm", import.meta.url) }).then(
    () => wasm,
  );
  return ready;
}

export const { record, recordingMetrics } = createEngine(init);
