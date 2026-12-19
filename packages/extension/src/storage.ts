import type {
  StoredAssetRecord,
  StoredAudioChunkRecord,
  StoredEventBatch,
  StoredRecordingMeta,
} from "./messages";
import type { DcastEvent } from "@domcast/player";

const DB_NAME = "domcast_ext_v1";
const DB_VERSION = 1;

const STORE_RECORDINGS = "recordings";
const STORE_EVENTS = "events";
const STORE_ASSETS = "assets";
const STORE_AUDIO = "audio";

interface InternalAssetRow extends StoredAssetRecord {
  key: string;
  recordingId: string;
}

let dbPromise: Promise<IDBDatabase> | null = null;

function openDb(): Promise<IDBDatabase> {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise<IDBDatabase>((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_RECORDINGS)) {
        db.createObjectStore(STORE_RECORDINGS, { keyPath: "id" });
      }
      if (!db.objectStoreNames.contains(STORE_EVENTS)) {
        const s = db.createObjectStore(STORE_EVENTS, { autoIncrement: true });
        s.createIndex("byRecording", "recordingId", { unique: false });
      }
      if (!db.objectStoreNames.contains(STORE_ASSETS)) {
        const s = db.createObjectStore(STORE_ASSETS, { keyPath: "key" });
        s.createIndex("byRecording", "recordingId", { unique: false });
      }
      if (!db.objectStoreNames.contains(STORE_AUDIO)) {
        const s = db.createObjectStore(STORE_AUDIO, { autoIncrement: true });
        s.createIndex("byRecording", "recordingId", { unique: false });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => {
      dbPromise = null;
      reject(req.error ?? new Error("Failed to open IndexedDB"));
    };
  });
  return dbPromise;
}

function reqToPromise<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("IndexedDB request failed"));
  });
}

function txDone(tx: IDBTransaction): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("IndexedDB transaction failed"));
    tx.onabort = () => reject(tx.error ?? new Error("IndexedDB transaction aborted"));
  });
}

export async function saveRecordingMeta(meta: StoredRecordingMeta): Promise<void> {
  const db = await openDb();
  const tx = db.transaction(STORE_RECORDINGS, "readwrite");
  tx.objectStore(STORE_RECORDINGS).put(meta);
  await txDone(tx);
}

export async function getRecordingMeta(id: string): Promise<StoredRecordingMeta | null> {
  const db = await openDb();
  const tx = db.transaction(STORE_RECORDINGS, "readonly");
  const res = await reqToPromise(tx.objectStore(STORE_RECORDINGS).get(id));
  return (res as StoredRecordingMeta | undefined) ?? null;
}

export async function listRecordings(): Promise<StoredRecordingMeta[]> {
  const db = await openDb();
  const tx = db.transaction(STORE_RECORDINGS, "readonly");
  const all = (await reqToPromise(
    tx.objectStore(STORE_RECORDINGS).getAll(),
  )) as StoredRecordingMeta[];
  return all.sort((a, b) => b.startedAt - a.startedAt);
}

export async function appendEventBatch(batch: StoredEventBatch): Promise<void> {
  if (batch.events.length === 0) return;
  const db = await openDb();
  const tx = db.transaction(STORE_EVENTS, "readwrite");
  tx.objectStore(STORE_EVENTS).add(batch);
  await txDone(tx);
}

export async function getAllEvents(recordingId: string): Promise<DcastEvent[]> {
  const db = await openDb();
  const tx = db.transaction(STORE_EVENTS, "readonly");
  const idx = tx.objectStore(STORE_EVENTS).index("byRecording");
  const batches = (await reqToPromise(idx.getAll(recordingId))) as StoredEventBatch[];
  batches.sort((a, b) => a.seq - b.seq);
  const out: DcastEvent[] = [];
  for (const batch of batches) {
    for (const ev of batch.events) {
      out.push(ev);
    }
  }
  out.sort((a, b) => a[0] - b[0]);
  return out;
}

export async function hasAsset(recordingId: string, hash: string): Promise<boolean> {
  const db = await openDb();
  const tx = db.transaction(STORE_ASSETS, "readonly");
  const key = `${recordingId}:${hash}`;
  const count = await reqToPromise(tx.objectStore(STORE_ASSETS).count(key));
  return count > 0;
}

export async function putAsset(
  recordingId: string,
  asset: StoredAssetRecord,
): Promise<boolean> {
  const exists = await hasAsset(recordingId, asset.hash);
  if (exists) return false;
  const db = await openDb();
  const tx = db.transaction(STORE_ASSETS, "readwrite");
  const row: InternalAssetRow = {
    key: `${recordingId}:${asset.hash}`,
    recordingId,
    hash: asset.hash,
    mime: asset.mime,
    bytes: asset.bytes,
    origUrl: asset.origUrl,
  };
  tx.objectStore(STORE_ASSETS).put(row);
  await txDone(tx);
  return true;
}

export async function getAssets(recordingId: string): Promise<StoredAssetRecord[]> {
  const db = await openDb();
  const tx = db.transaction(STORE_ASSETS, "readonly");
  const idx = tx.objectStore(STORE_ASSETS).index("byRecording");
  const rows = (await reqToPromise(idx.getAll(recordingId))) as InternalAssetRow[];
  return rows.map((r) => ({
    hash: r.hash,
    mime: r.mime,
    bytes: r.bytes instanceof Uint8Array ? r.bytes : new Uint8Array(r.bytes as ArrayBufferLike),
    origUrl: r.origUrl,
  }));
}

export async function appendAudioChunk(chunk: StoredAudioChunkRecord): Promise<void> {
  const db = await openDb();
  const tx = db.transaction(STORE_AUDIO, "readwrite");
  tx.objectStore(STORE_AUDIO).add(chunk);
  await txDone(tx);
}

export async function getAudioChunks(
  recordingId: string,
): Promise<StoredAudioChunkRecord[]> {
  const db = await openDb();
  const tx = db.transaction(STORE_AUDIO, "readonly");
  const idx = tx.objectStore(STORE_AUDIO).index("byRecording");
  const rows = (await reqToPromise(idx.getAll(recordingId))) as StoredAudioChunkRecord[];
  rows.sort((a, b) => a.seq - b.seq);
  return rows.map((r) => ({
    ...r,
    bytes: r.bytes instanceof Uint8Array ? r.bytes : new Uint8Array(r.bytes as ArrayBufferLike),
  }));
}

async function deleteByRecordingIndex(
  db: IDBDatabase,
  storeName: string,
  recordingId: string,
): Promise<void> {
  const tx = db.transaction(storeName, "readwrite");
  const idx = tx.objectStore(storeName).index("byRecording");
  await new Promise<void>((resolve, reject) => {
    const req = idx.openKeyCursor(recordingId);
    req.onsuccess = () => {
      const cursor = req.result;
      if (cursor) {
        tx.objectStore(storeName).delete(cursor.primaryKey);
        cursor.continue();
      }
    };
    req.onerror = () => reject(req.error ?? new Error("Cursor delete failed"));
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("Delete tx failed"));
  });
}

export async function deleteRecording(recordingId: string): Promise<void> {
  const db = await openDb();
  const tx = db.transaction(STORE_RECORDINGS, "readwrite");
  tx.objectStore(STORE_RECORDINGS).delete(recordingId);
  await txDone(tx);
  await Promise.all([
    deleteByRecordingIndex(db, STORE_EVENTS, recordingId),
    deleteByRecordingIndex(db, STORE_ASSETS, recordingId),
    deleteByRecordingIndex(db, STORE_AUDIO, recordingId),
  ]);
}
