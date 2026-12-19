import type { CdpTransport } from "@domcast/engine";

/** The parts of Playwright's `CDPSession` the transport uses (playwright-core >= 1.66). */
export interface CdpSessionLike {
  send(method: string, params?: object): Promise<any>;
  on(event: "event", listener: (event: { method: string; params?: any }) => void): unknown;
  off(event: "event", listener: (event: { method: string; params?: any }) => void): unknown;
}

type Pending = { resolve: (v: object) => void; reject: (e: unknown) => void };

/**
 * `CdpTransport` over a Playwright `CDPSession` for one page.
 *
 * Playwright's `CDPSession.send` cannot address flattened child sessions, so child targets the
 * engine auto-attaches (out-of-process iframes) use CDP's non-flattened mode: the transport
 * sends `Target.setAutoAttach` with `flatten: false`, wraps child commands in
 * `Target.sendMessageToTarget` and unwraps `Target.receivedMessageFromTarget`. Nested children
 * get path ids (`"<parent>/<child>"`) so their messages route through each parent.
 */
export function cdpSessionTransport(cdp: CdpSessionLike): CdpTransport & { close(): void } {
  const listeners = new Set<(method: string, params: object, sessionId?: string) => void>();
  const pending = new Map<string, Pending>();
  let nextId = 1;

  const split = (sid: string): [string | null, string] => {
    const i = sid.lastIndexOf("/");
    return i < 0 ? [null, sid] : [sid.slice(0, i), sid.slice(i + 1)];
  };

  const send = (sessionId: string | null, method: string, params: object): Promise<object> => {
    if (method === "Target.setAutoAttach") params = { ...params, flatten: false };
    if (!sessionId) return cdp.send(method, params).catch((e: unknown) => Promise.reject(asTransportError(e)));
    const id = nextId++;
    const key = `${sessionId}:${id}`;
    return new Promise((resolve, reject) => {
      pending.set(key, { resolve, reject });
      const [parent, own] = split(sessionId);
      send(parent, "Target.sendMessageToTarget", {
        sessionId: own,
        message: JSON.stringify({ id, method, params }),
      }).catch((e) => {
        pending.delete(key);
        reject(e);
      });
    });
  };

  const dispatch = (sessionId: string | null, method: string, params: any): void => {
    if (method === "Target.receivedMessageFromTarget") {
      const child = sessionId ? `${sessionId}/${params.sessionId}` : String(params.sessionId);
      const msg = JSON.parse(params.message);
      if (msg.id !== undefined) {
        const key = `${child}:${msg.id}`;
        const p = pending.get(key);
        if (!p) return;
        pending.delete(key);
        if (msg.error) p.reject({ code: msg.error.code, message: msg.error.message });
        else p.resolve(msg.result ?? {});
      } else {
        dispatch(child, msg.method, msg.params ?? {});
      }
      return;
    }
    if (method === "Target.detachedFromTarget" && params.sessionId) {
      const child = sessionId ? `${sessionId}/${params.sessionId}` : String(params.sessionId);
      for (const [key, p] of pending) {
        if (key.startsWith(`${child}:`) || key.startsWith(`${child}/`)) {
          pending.delete(key);
          p.reject(Object.assign(new Error("child target detached"), { disconnected: true }));
        }
      }
    }
    if (sessionId && (method === "Target.attachedToTarget" || method === "Target.detachedFromTarget")) {
      params = { ...params, sessionId: `${sessionId}/${params.sessionId}` };
    }
    for (const l of listeners) l(method, params ?? {}, sessionId ?? undefined);
  };

  const onEvent = (e: { method: string; params?: any }) => dispatch(null, e.method, e.params ?? {});
  cdp.on("event", onEvent);

  return {
    send,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    close() {
      cdp.off("event", onEvent);
      for (const p of pending.values()) p.reject(Object.assign(new Error("transport closed"), { disconnected: true }));
      pending.clear();
    },
  };
}

function asTransportError(e: unknown): unknown {
  const message = e instanceof Error ? e.message : String(e);
  if (/Target (page, context or browser )?(has been )?closed|Session closed|detached/i.test(message)) {
    return Object.assign(new Error(message), { disconnected: true });
  }
  return e;
}
