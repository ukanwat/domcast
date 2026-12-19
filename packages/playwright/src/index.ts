import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { record, type Recording, type StopReport } from "@domcast/engine";
import { cdpSessionTransport, type CdpSessionLike } from "./transport";

export { cdpSessionTransport, type CdpSessionLike };
export type { StopReport };

/** The parts of a Playwright `Page` used: its context opens the CDP session (Chromium only). */
export interface PlaywrightPageLike {
  context(): { newCDPSession(page: any): Promise<CdpSessionLike & { detach(): Promise<void> }> };
}

export interface AttachDomcastOptions {
  /** Capture console and network trace events (`log`/`net`). Defaults to false. */
  trace?: boolean;
  /** Canvas frame rate (0 disables). Defaults to 5. */
  canvasFps?: number;
  /** Periodic keyframe interval in ms. Defaults to 5000. */
  keyframeIntervalMs?: number;
  /** Navigate the page to this URL once recording is set up. */
  url?: string;
}

export interface MarkOptions {
  label?: string;
  selector?: string;
  data?: unknown;
}

export interface SaveResult {
  path: string;
  bytes: number;
  report: StopReport;
}

export interface PlaywrightDomcast {
  /** Adds a named chapter/step marker; resolves to its timeline time in ms. */
  mark(name: string, opts?: MarkOptions): Promise<number>;
  /** Ends the recording: the finished `.dcast` bytes and the stop-time report. */
  stop(): Promise<{ bytes: Uint8Array; report: StopReport }>;
  /** Ends the recording and writes it to `filePath`. */
  save(filePath: string): Promise<SaveResult>;
}

/**
 * Records a Playwright `Page` with domcast's CDP engine (the recorder `domcast rec` uses,
 * compiled to WebAssembly) over `page.context().newCDPSession(page)`. Everything visible comes
 * from the browser engine; nothing serializes the DOM in the page. The tab keeps its real
 * viewport. Chromium only.
 */
export async function attachDomcast(page: PlaywrightPageLike, opts: AttachDomcastOptions = {}): Promise<PlaywrightDomcast> {
  const cdp = await page.context().newCDPSession(page);
  const transport = cdpSessionTransport(cdp);
  let recording: Recording;
  try {
    recording = await record(transport, {
      url: opts.url,
      trace: opts.trace ?? false,
      canvasFps: opts.canvasFps,
      keyframeIntervalMs: opts.keyframeIntervalMs,
    });
  } catch (e) {
    transport.close();
    await cdp.detach().catch(() => {});
    throw e;
  }

  let result: Promise<{ bytes: Uint8Array; report: StopReport }> | undefined;
  const stop = () =>
    (result ??= recording.stop().finally(async () => {
      transport.close();
      await cdp.detach().catch(() => {});
    }));

  return {
    mark: (name, o = {}) => recording.mark(name, o),
    stop,
    async save(filePath) {
      const { bytes, report } = await stop();
      const dir = path.dirname(filePath);
      if (dir) mkdirSync(dir, { recursive: true });
      writeFileSync(filePath, bytes);
      return { path: filePath, bytes: bytes.length, report };
    },
  };
}
