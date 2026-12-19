/** The Chrome MV3 APIs the extension uses (zero-dependency typings). */
declare namespace chrome {
  export namespace runtime {
    function getURL(path: string): string;
    function sendMessage(message: unknown): Promise<unknown>;
    const onMessage: {
      addListener(callback: (message: unknown, sender: unknown, sendResponse: (response?: unknown) => void) => boolean | void): void;
    };
  }
  export namespace tabs {
    interface Tab {
      id?: number;
      url?: string;
      title?: string;
    }
    function get(tabId: number): Promise<Tab>;
    function query(q: { active?: boolean; currentWindow?: boolean; url?: string }): Promise<Tab[]>;
    function create(props: { url: string }): Promise<Tab>;
  }
  // `debugger` is a reserved word: declare under another name and re-export (as @types/chrome does).
  export namespace _debugger {
    interface Debuggee {
      tabId?: number;
    }
    interface DebuggerSession extends Debuggee {
      sessionId?: string;
    }
    function attach(target: Debuggee, requiredVersion: string): Promise<void>;
    function detach(target: Debuggee): Promise<void>;
    function sendCommand(target: DebuggerSession, method: string, params?: object): Promise<unknown>;
    const onEvent: {
      addListener(cb: (source: DebuggerSession, method: string, params?: object) => void): void;
      removeListener(cb: (source: DebuggerSession, method: string, params?: object) => void): void;
    };
    const onDetach: {
      addListener(cb: (source: Debuggee, reason: string) => void): void;
      removeListener(cb: (source: Debuggee, reason: string) => void): void;
    };
  }
  export { _debugger as debugger };
  export namespace downloads {
    function download(opts: { url: string; filename?: string; saveAs?: boolean }): Promise<number>;
  }
  export namespace action {
    function setBadgeText(d: { text: string }): Promise<void>;
    function setBadgeBackgroundColor(d: { color: string }): Promise<void>;
  }
}
