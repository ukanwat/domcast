import type { AssetKind } from "@domcast/capture";
import type { DcastEvent } from "@domcast/player";

export const EXT_SOURCE_MAIN = "domcast-ext-main";
export const EXT_SOURCE_CONTENT = "domcast-ext-content";
export const GENERATOR_NAME = "domcast-extension/1.0.0";

export interface RecordingOptions {
  mic: boolean;
  tabAudio: boolean;
  trace: boolean;
}

export interface RecordingStatus {
  state: "idle" | "recording" | "stopping";
  recordingId: string | null;
  tabId: number | null;
  tabTitle: string;
  tabUrl: string;
  startedAt: number | null;
  elapsedMs: number;
  epoch: number;
  eventCount: number;
  assetCount: number;
  markerCount: number;
  options: RecordingOptions;
  audioActive: boolean;
  hostPermissionGranted: boolean;
  lastRecordingId: string | null;
  error: string | null;
}

export interface SerializedAssetHint {
  url: string;
  kind: AssetKind;
  baseUrl?: string;
  mime?: string;
  bytesBase64?: string;
  dataUrl?: string;
  width?: number;
  height?: number;
}

export interface RecordingPageMeta {
  t: number;
  url: string;
  title: string;
  epoch: number;
}

export interface StoredRecordingMeta {
  id: string;
  createdAt: string;
  title: string;
  url: string;
  viewport: { w: number; h: number; dpr: number };
  colorScheme: "light" | "dark";
  durationMs: number;
  startedAt: number;
  stoppedAt: number | null;
  trace: boolean;
  pages: RecordingPageMeta[];
  markers: Array<{
    t: number;
    name: string;
    label?: string;
    targetId?: number;
    data?: unknown;
  }>;
  eventCount: number;
  assetCount: number;
  audioKinds: Array<{ id: string; kind: "mic" | "tab"; mime: string; startMs: number }>;
  /** Mapping from discovered original/synthetic URL to 16-hex SHA-256 asset hash */
  urlMap: Record<string, string>;
  /** Rewritten CSS text for CORS-blocked external stylesheets fetched by background worker */
  fetchedStylesheets: Record<string, string>;
}

export interface StoredAssetRecord {
  hash: string;
  mime: string;
  bytes: Uint8Array;
  origUrl?: string;
}

export interface StoredAudioChunkRecord {
  recordingId: string;
  trackId: string;
  kind: "mic" | "tab";
  seq: number;
  mime: string;
  bytes: Uint8Array;
}

export interface StoredEventBatch {
  recordingId: string;
  epoch: number;
  seq: number;
  events: DcastEvent[];
}

export type RuntimeMessage =
  | { type: "popup:get-status" }
  | { type: "popup:start"; options: RecordingOptions }
  | { type: "popup:stop" }
  | { type: "popup:mark"; label?: string }
  | { type: "popup:open-studio"; recordingId?: string }
  | { type: "popup:request-host-perm" }
  | {
      type: "capture:events";
      recordingId: string;
      epoch: number;
      baseOffsetMs: number;
      events: DcastEvent[];
    }
  | {
      type: "capture:asset";
      recordingId: string;
      hint: SerializedAssetHint;
    }
  | {
      type: "capture:page-meta";
      recordingId: string;
      epoch: number;
      url: string;
      title: string;
      viewport: { w: number; h: number; dpr: number };
      colorScheme: "light" | "dark";
    }
  | {
      type: "offscreen:start-audio";
      recordingId: string;
      mic: boolean;
      tabStreamId?: string;
      startMs: number;
    }
  | { type: "offscreen:stop-audio"; recordingId: string }
  | { type: "offscreen:ping" }
  | {
      type: "content:init";
      recordingId: string;
      epoch: number;
      trace: boolean;
      baseOffsetMs: number;
    }
  | { type: "content:stop" }
  | { type: "content:mark"; name: string; label?: string; data?: unknown };

export type WindowBridgeMessage =
  | {
      source: typeof EXT_SOURCE_MAIN;
      type: "events";
      recordingId: string;
      epoch: number;
      events: DcastEvent[];
    }
  | {
      source: typeof EXT_SOURCE_MAIN;
      type: "asset";
      recordingId: string;
      hint: SerializedAssetHint;
    }
  | {
      source: typeof EXT_SOURCE_MAIN;
      type: "page-meta";
      recordingId: string;
      epoch: number;
      url: string;
      title: string;
      viewport: { w: number; h: number; dpr: number };
      colorScheme: "light" | "dark";
    }
  | {
      source: typeof EXT_SOURCE_MAIN;
      type: "ready";
      recordingId: string;
      epoch: number;
    };

export type WindowCommandMessage =
  | {
      source: typeof EXT_SOURCE_CONTENT;
      type: "start";
      recordingId: string;
      epoch: number;
      trace: boolean;
    }
  | {
      source: typeof EXT_SOURCE_CONTENT;
      type: "stop";
    }
  | {
      source: typeof EXT_SOURCE_CONTENT;
      type: "mark";
      name: string;
      label?: string;
      data?: unknown;
    };
