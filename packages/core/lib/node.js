import { readFile } from "node:fs/promises";
import * as wasm from "../dist/core.js";
import { createCore } from "./api.js";

let ready;
/** Loads the core module (done automatically on first call). */
export function init() {
  ready ??= readFile(new URL("../dist/core_bg.wasm", import.meta.url)).then((module) => {
    wasm.initSync({ module });
    return wasm;
  });
  return ready;
}

export const {
  decode, encode, inspect, search, diff, patch, redactPii, verifyNoPii,
  edit, trim, cut, speed, compressIdle, concat, verify,
} = createCore(init);
