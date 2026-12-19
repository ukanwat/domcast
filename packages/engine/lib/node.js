import { readFile } from "node:fs/promises";
import * as wasm from "../dist/engine.js";
import { createEngine } from "./api.js";

let ready;
/** Loads the engine module (done automatically on first call). */
export function init() {
  ready ??= readFile(new URL("../dist/engine_bg.wasm", import.meta.url)).then((module) => {
    wasm.initSync({ module });
    return wasm;
  });
  return ready;
}

export const { record, recordingMetrics } = createEngine(init);
