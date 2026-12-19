import initWasm, * as wasm from "../dist/opt.js";
import { createOpt } from "./api.js";

let ready;
/** Loads the opt module (done automatically on first call); `source` as in `init` of the core entry. */
export function init(source) {
  ready ??= initWasm({ module_or_path: source ?? new URL("../dist/opt_bg.wasm", import.meta.url) }).then(
    () => wasm,
  );
  return ready;
}

export const { opt } = createOpt(init);
