// Promise-based wrapper over the wasm exports. No recording logic lives here: the Recorder in
// crates/domcast-cdp-wasm runs the same engine and host flow as `domcast rec --cdp`. This file
// only wires a JS CDP transport to it and converts JSON.

/** @param {Uint8Array | ArrayBuffer | ArrayBufferView} b */
function u8(b) {
  if (b instanceof Uint8Array) return b;
  if (b instanceof ArrayBuffer) return new Uint8Array(b);
  if (ArrayBuffer.isView(b)) return new Uint8Array(b.buffer, b.byteOffset, b.byteLength);
  throw new TypeError("expected a Uint8Array or ArrayBuffer with .dcast bytes");
}

/** @param {() => Promise<any>} load resolves to the initialised engine wasm module */
export function createEngine(load) {
  return {
    async record(transport, options = {}) {
      const wasm = await load();
      const rec = new wasm.Recorder(
        (sessionId, method, params) => transport.send(sessionId ?? null, method, params),
        JSON.stringify(options),
      );
      // Subscribe before setup so nothing between attach and the first read is lost.
      const unsubscribe = transport.subscribe((method, params, sessionId) =>
        rec.pushEvent(method, params, sessionId ?? undefined),
      );
      let keyframe;
      try {
        keyframe = await rec.start();
      } catch (e) {
        unsubscribe();
        rec.free();
        throw e;
      }
      let stopped = false;
      return {
        keyframe,
        mark: (name, { label, selector, data } = {}) =>
          rec.mark(name, label, selector, data === undefined ? undefined : JSON.stringify(data)),
        status: async () => JSON.parse(await rec.status()),
        async stop() {
          if (stopped) throw new Error("domcast: recording already stopped");
          stopped = true;
          try {
            const out = await rec.stop();
            return { bytes: out.bytes, report: JSON.parse(out.report) };
          } finally {
            unsubscribe();
            rec.free();
          }
        },
      };
    },
    async recordingMetrics(bytes) {
      return JSON.parse((await load()).recordingMetrics(u8(bytes)));
    },
  };
}
