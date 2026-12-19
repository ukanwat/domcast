import type { CdpTransport } from "@domcast/engine";

/**
 * `CdpTransport` over `chrome.debugger` for one tab. Child targets the engine auto-attaches
 * (flattened, e.g. out-of-process iframes) are addressed as `{ tabId, sessionId }`.
 */
export function debuggerTransport(tabId: number, onDetach: (reason: string) => void): CdpTransport & { close(): void } {
  const listeners = new Set<(method: string, params: object, sessionId?: string) => void>();
  const onEvent = (source: chrome.debugger.DebuggerSession, method: string, params?: object) => {
    if (source.tabId !== tabId) return;
    for (const l of listeners) l(method, params ?? {}, source.sessionId);
  };
  const onDetached = (source: chrome.debugger.Debuggee, reason: string) => {
    if (source.tabId === tabId) onDetach(reason);
  };
  chrome.debugger.onEvent.addListener(onEvent);
  chrome.debugger.onDetach.addListener(onDetached);
  return {
    async send(sessionId, method, params) {
      const target: chrome.debugger.DebuggerSession = sessionId ? { tabId, sessionId } : { tabId };
      try {
        return ((await chrome.debugger.sendCommand(target, method, params)) as object | undefined) ?? {};
      } catch (e) {
        throw asTransportError(e);
      }
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    close() {
      chrome.debugger.onEvent.removeListener(onEvent);
      chrome.debugger.onDetach.removeListener(onDetached);
    },
  };
}

/** chrome.debugger rejects with an Error whose message is the CDP error JSON or a reason. */
function asTransportError(e: unknown): unknown {
  const message = e instanceof Error ? e.message : String(e);
  try {
    const cdp = JSON.parse(message);
    if (typeof cdp?.code === "number") return { code: cdp.code, message: cdp.message };
  } catch {
    // not a CDP error object
  }
  if (/not attached|No tab with given id|Detached while handling command|Cannot access/i.test(message)) {
    return Object.assign(new Error(message), { disconnected: true });
  }
  return e;
}
