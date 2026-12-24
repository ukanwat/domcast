// Typed, promise-based wrapper over the wasm exports. No domcast logic lives here: every
// call goes straight to crates/domcast-wasm, which calls the same domcast-format /
// domcast-opt functions as the `domcast` CLI. This file only converts arguments
// (objects -> JSON, ArrayBuffer -> Uint8Array) and parses results.

/** @param {Uint8Array | ArrayBuffer | ArrayBufferView} b */
function u8(b) {
  if (b instanceof Uint8Array) return b;
  if (b instanceof ArrayBuffer) return new Uint8Array(b);
  if (ArrayBuffer.isView(b)) return new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
  throw new TypeError("expected a Uint8Array or ArrayBuffer with .dcast bytes");
}

function output(raw) {
  return { bytes: raw.bytes, report: JSON.parse(raw.report) };
}

/** @param {() => Promise<any>} load resolves to the initialised core wasm module */
export function createCore(load) {
  const edit = async (bytes, ops = {}) => output((await load()).edit(u8(bytes), JSON.stringify(ops)));
  return {
    async decode(bytes) {
      const raw = (await load()).decode(u8(bytes));
      const { flags, doc } = JSON.parse(raw.json);
      return { doc, flags, assets: new Map(raw.assets) };
    },
    async encode(doc, assets = new Map(), { flags = 0, timeline = "structured" } = {}) {
      const pairs = assets instanceof Map ? [...assets] : Object.entries(assets);
      return (await load()).encode(JSON.stringify(doc), pairs.map(([k, v]) => [k, u8(v)]), flags >>> 0, timeline === "json");
    },
    async inspect(bytes, opts = {}) {
      return JSON.parse((await load()).inspect(u8(bytes), JSON.stringify(opts)));
    },
    async search(bytes, query) {
      return JSON.parse((await load()).search(u8(bytes), String(query)));
    },
    async diff(bytes, { from, to }) {
      return JSON.parse((await load()).diff(u8(bytes), from, to));
    },
    async patch(bytes, rules, { dryRun = false } = {}) {
      const spec = Array.isArray(rules) ? { ops: rules } : rules;
      return output((await load()).patch(u8(bytes), JSON.stringify(spec), JSON.stringify({ dryRun })));
    },
    async redactPii(bytes) {
      return output((await load()).redactPii(u8(bytes)));
    },
    async verifyNoPii(bytes) {
      return JSON.parse((await load()).verifyNoPii(u8(bytes)));
    },
    edit,
    trim: (bytes, { start, end }) => edit(bytes, { trim: [start, end] }),
    cut: (bytes, ranges) =>
      edit(bytes, { cuts: (Array.isArray(ranges) ? ranges : [ranges]).map((r) => [r.start, r.end]) }),
    speed: (bytes, spec) =>
      typeof spec === "number"
        ? edit(bytes, { speed: spec })
        : spec.start === undefined && spec.end === undefined
          ? edit(bytes, { speed: spec.factor })
          : edit(bytes, { speedRanges: [[spec.start ?? 0, spec.end, spec.factor]] }),
    compressIdle: (bytes, { threshold }) => edit(bytes, { compressIdle: threshold }),
    async concat(inputs) {
      return output((await load()).concat(inputs.map(u8)));
    },
    async verify(bytes) {
      return JSON.parse((await load()).verify(u8(bytes)));
    },
  };
}

/** @param {() => Promise<any>} load resolves to the initialised opt wasm module */
export function createOpt(load) {
  return {
    async opt(bytes, opts = {}) {
      return output((await load()).opt(u8(bytes), JSON.stringify(opts)));
    },
  };
}
