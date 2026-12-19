import type { RuntimeMessage } from "./messages";
import { appendAudioChunk } from "./storage";

interface ActiveRecorder {
  id: string;
  kind: "mic" | "tab";
  mime: string;
  startMs: number;
  seq: number;
  stream: MediaStream;
  recorder: MediaRecorder;
  pendingWrites: Array<Promise<void>>;
}

const activeRecorders: ActiveRecorder[] = [];
let playbackCtx: AudioContext | null = null;

function pickOpusMime(): string {
  const candidates = [
    "audio/ogg; codecs=opus",
    "audio/webm; codecs=opus",
    "audio/webm",
  ];
  for (const mime of candidates) {
    if (typeof MediaRecorder !== "undefined" && MediaRecorder.isTypeSupported(mime)) {
      return mime;
    }
  }
  return "audio/webm";
}

function attachRecorder(
  recordingId: string,
  kind: "mic" | "tab",
  stream: MediaStream,
  startMs: number,
): ActiveRecorder {
  const mime = pickOpusMime();
  const trackId = `${kind}_${Date.now().toString(36)}`;
  const recorder = new MediaRecorder(stream, {
    mimeType: mime,
    audioBitsPerSecond: 32000,
  });

  const entry: ActiveRecorder = {
    id: trackId,
    kind,
    mime,
    startMs,
    seq: 0,
    stream,
    recorder,
    pendingWrites: [],
  };

  recorder.ondataavailable = (ev) => {
    if (!ev.data || ev.data.size === 0) return;
    const seq = entry.seq++;
    const p = ev.data
      .arrayBuffer()
      .then((ab) =>
        appendAudioChunk({
          recordingId,
          trackId,
          kind,
          seq,
          mime,
          bytes: new Uint8Array(ab),
        }),
      )
      .catch(() => {
        // Ignore chunk write errors if DB closed
      });
    entry.pendingWrites.push(p);
  };

  recorder.start(1000);
  return entry;
}

async function startAudio(
  recordingId: string,
  mic: boolean,
  tabStreamId: string | undefined,
  startMs: number,
): Promise<{ ok: boolean; error?: string }> {
  // Stop any stale recorders first
  await stopAudio();

  const errors: string[] = [];

  if (tabStreamId) {
    try {
      const tabStream = await navigator.mediaDevices.getUserMedia({
        audio: {
          mandatory: {
            chromeMediaSource: "tab",
            chromeMediaSourceId: tabStreamId,
          },
        } as unknown as MediaTrackConstraints,
        video: false,
      });
      // Keep tab audio audible to the user while capturing
      playbackCtx = new AudioContext();
      const source = playbackCtx.createMediaStreamSource(tabStream);
      source.connect(playbackCtx.destination);

      activeRecorders.push(attachRecorder(recordingId, "tab", tabStream, startMs));
    } catch (err) {
      errors.push(`Tab audio: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  if (mic) {
    try {
      const micStream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
        video: false,
      });
      activeRecorders.push(attachRecorder(recordingId, "mic", micStream, startMs));
    } catch (err) {
      errors.push(`Mic: ${err instanceof Error ? err.message : String(err)}`);
    }
  }

  if (activeRecorders.length === 0) {
    return { ok: false, error: errors.join("; ") || "No audio streams started" };
  }
  return { ok: true, error: errors.length > 0 ? errors.join("; ") : undefined };
}

async function stopAudio(): Promise<
  Array<{ id: string; kind: "mic" | "tab"; mime: string; startMs: number }>
> {
  const list = activeRecorders.splice(0, activeRecorders.length);
  const meta: Array<{ id: string; kind: "mic" | "tab"; mime: string; startMs: number }> = [];

  await Promise.all(
    list.map(
      (entry) =>
        new Promise<void>((resolve) => {
          const finalize = async () => {
            try {
              await Promise.all(entry.pendingWrites);
            } finally {
              for (const t of entry.stream.getTracks()) t.stop();
              meta.push({
                id: entry.id,
                kind: entry.kind,
                mime: entry.mime,
                startMs: entry.startMs,
              });
              resolve();
            }
          };

          if (entry.recorder.state === "inactive") {
            void finalize();
            return;
          }
          entry.recorder.addEventListener("stop", () => void finalize(), { once: true });
          try {
            entry.recorder.stop();
          } catch {
            void finalize();
          }
        }),
    ),
  );

  if (playbackCtx) {
    try {
      await playbackCtx.close();
    } catch {
      // ignore
    }
    playbackCtx = null;
  }

  return meta;
}

chrome.runtime.onMessage.addListener((raw, _sender, sendResponse) => {
  const msg = raw as RuntimeMessage | undefined;
  if (!msg) return false;

  if (msg.type === "offscreen:ping") {
    sendResponse({ ok: true });
    return false;
  }

  if (msg.type === "offscreen:start-audio") {
    void startAudio(msg.recordingId, msg.mic, msg.tabStreamId, msg.startMs).then(sendResponse);
    return true;
  }

  if (msg.type === "offscreen:stop-audio") {
    void stopAudio().then((tracks) => sendResponse({ ok: true, tracks }));
    return true;
  }

  return false;
});
