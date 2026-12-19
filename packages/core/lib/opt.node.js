import { readFile } from "node:fs/promises";
import * as wasm from "../dist/opt.js";
import { createOpt } from "./api.js";

let ready;
/** Loads the opt module (done automatically on first call). */
export function init() {
  ready ??= readFile(new URL("../dist/opt_bg.wasm", import.meta.url)).then((module) => {
    wasm.initSync({ module });
    return wasm;
  });
  return ready;
}

export const { opt } = createOpt(init);
