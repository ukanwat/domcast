// Handoff of finished recordings from the extension to the editor: an IndexedDB store in the
// extension's origin. The extension's service worker puts the bytes; the editor (opened as
// editor.html?id=<id>) reads them. Outside the extension the editor opens files instead.

const DB = "domcast";
const STORE = "recordings";

export interface StoredRecording {
  id: string;
  name: string;
  createdAt: number;
  bytes: Uint8Array;
}

function open(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB, 1);
    req.onupgradeneeded = () => req.result.createObjectStore(STORE, { keyPath: "id" });
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function tx<T>(mode: IDBTransactionMode, run: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const db = await open();
  try {
    return await new Promise<T>((resolve, reject) => {
      const req = run(db.transaction(STORE, mode).objectStore(STORE));
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  } finally {
    db.close();
  }
}

export const putRecording = (rec: StoredRecording) => tx("readwrite", (s) => s.put(rec)).then(() => undefined);
export const getRecording = (id: string) => tx<StoredRecording | undefined>("readonly", (s) => s.get(id));
