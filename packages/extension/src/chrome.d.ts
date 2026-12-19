/**
 * Minimal strict Chrome MV3 API declarations for zero-dependency builds.
 */
declare namespace chrome {
  namespace runtime {
    interface MessageSender {
      tab?: tabs.Tab;
      frameId?: number;
      id?: string;
      url?: string;
    }
    interface LastError {
      message?: string;
    }
    const lastError: LastError | undefined;
    function getURL(path: string): string;
    function sendMessage<T = unknown, R = unknown>(message: T): Promise<R>;
    function getContexts(filter: {
      contextTypes?: string[];
      documentUrls?: string[];
    }): Promise<Array<{ contextType: string; documentUrl?: string }>>;
    const onMessage: {
      addListener(
        callback: (
          message: unknown,
          sender: MessageSender,
          sendResponse: (response?: unknown) => void,
        ) => boolean | void,
      ): void;
      removeListener(
        callback: (
          message: unknown,
          sender: MessageSender,
          sendResponse: (response?: unknown) => void,
        ) => boolean | void,
      ): void;
    };
    const onInstalled: {
      addListener(callback: () => void): void;
    };
  }

  namespace tabs {
    interface Tab {
      id?: number;
      url?: string;
      title?: string;
      active?: boolean;
      windowId?: number;
    }
    function query(queryInfo: {
      active?: boolean;
      currentWindow?: boolean;
    }): Promise<Tab[]>;
    function create(createProperties: {
      url: string;
      active?: boolean;
    }): Promise<Tab>;
    function get(tabId: number): Promise<Tab>;
    function sendMessage<T = unknown, R = unknown>(
      tabId: number,
      message: T,
    ): Promise<R>;
    const onRemoved: {
      addListener(callback: (tabId: number) => void): void;
    };
  }

  namespace scripting {
    interface InjectionTarget {
      tabId: number;
      allFrames?: boolean;
      frameIds?: number[];
    }
    function executeScript<T = unknown>(injection: {
      target: InjectionTarget;
      files?: string[];
      func?: (...args: unknown[]) => T;
      args?: unknown[];
      world?: "ISOLATED" | "MAIN";
      injectImmediately?: boolean;
    }): Promise<Array<{ frameId: number; result?: T }>>;
  }

  namespace webNavigation {
    interface WebNavigationTransitionCallbackDetails {
      tabId: number;
      url: string;
      frameId: number;
      processId: number;
      timeStamp: number;
      transitionType: string;
    }
    const onCommitted: {
      addListener(
        callback: (details: WebNavigationTransitionCallbackDetails) => void,
      ): void;
    };
    const onCompleted: {
      addListener(
        callback: (details: WebNavigationTransitionCallbackDetails) => void,
      ): void;
    };
  }

  namespace storage {
    interface StorageArea {
      get<T = Record<string, unknown>>(
        keys?: string | string[] | Record<string, unknown> | null,
      ): Promise<T>;
      set(items: Record<string, unknown>): Promise<void>;
      remove(keys: string | string[]): Promise<void>;
    }
    const session: StorageArea;
    const local: StorageArea;
  }

  namespace offscreen {
    type Reason =
      | "AUDIO_PLAYBACK"
      | "USER_MEDIA"
      | "DISPLAY_MEDIA"
      | "CLIPBOARD"
      | "LOCAL_STORAGE"
      | "WORKERS"
      | "BLOBS";
    function createDocument(parameters: {
      url: string;
      reasons: Reason[];
      justification: string;
    }): Promise<void>;
    function closeDocument(): Promise<void>;
    const hasDocument: (() => Promise<boolean>) | undefined;
  }

  namespace tabCapture {
    function getMediaStreamId(options: {
      targetTabId?: number;
      consumerTabId?: number;
    }): Promise<string>;
  }

  namespace permissions {
    interface Permissions {
      permissions?: string[];
      origins?: string[];
    }
    function contains(permissions: Permissions): Promise<boolean>;
    function request(permissions: Permissions): Promise<boolean>;
  }

  namespace downloads {
    function download(options: {
      url: string;
      filename?: string;
      saveAs?: boolean;
    }): Promise<number>;
  }

  namespace action {
    function setBadgeText(details: { text: string; tabId?: number }): Promise<void>;
    function setBadgeBackgroundColor(details: {
      color: string;
      tabId?: number;
    }): Promise<void>;
    function setTitle(details: { title: string; tabId?: number }): Promise<void>;
  }
}
