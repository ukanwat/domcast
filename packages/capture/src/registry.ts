/**
 * Stable monotonic u32 ID registries for DOM nodes and CSSStyleSheets.
 * Uses WeakMap for forward lookups (zero retention leaks) and WeakRef-backed
 * Maps for reverse lookups when supported by the runtime.
 */

const MAX_U32 = 0xffffffff;

function makeRef<T extends object>(value: T): WeakRef<T> | T {
  return typeof WeakRef === "function" ? new WeakRef(value) : value;
}

function deref<T extends object>(ref: WeakRef<T> | T | undefined): T | undefined {
  if (ref === undefined) return undefined;
  if (typeof WeakRef === "function" && ref instanceof WeakRef) {
    return ref.deref();
  }
  return ref as T;
}

export class NodeRegistry {
  private readonly nodeToId = new WeakMap<Node, number>();
  private readonly idToNode = new Map<number, WeakRef<Node> | Node>();
  private nextId = 1;

  /** Reserves ID 0 for the root document node. */
  bindRoot(doc: Document): number {
    const existing = this.nodeToId.get(doc);
    if (existing !== undefined) return existing;
    this.nodeToId.set(doc, 0);
    this.idToNode.set(0, makeRef(doc));
    return 0;
  }

  /** Returns the existing ID for a node, or allocates a new monotonic u32 ID. */
  getOrCreate(node: Node): number {
    const existing = this.nodeToId.get(node);
    if (existing !== undefined) {
      // Refresh reverse mapping if it was previously pruned on detach
      if (!this.idToNode.has(existing)) {
        this.idToNode.set(existing, makeRef(node));
      }
      return existing;
    }
    const id = this.nextId;
    this.nextId = id >= MAX_U32 ? 1 : id + 1;
    this.nodeToId.set(node, id);
    this.idToNode.set(id, makeRef(node));
    return id;
  }

  /** Returns the existing ID for a node without allocating one. */
  getId(node: Node): number | undefined {
    return this.nodeToId.get(node);
  }

  /** Returns the live Node for an ID, or undefined if unknown/GC'd. */
  getNode(id: number): Node | undefined {
    const ref = this.idToNode.get(id);
    if (ref === undefined) return undefined;
    const node = deref(ref);
    if (!node) {
      this.idToNode.delete(id);
      return undefined;
    }
    return node;
  }

  /** Drops the reverse-map entry for a permanently removed node ID. */
  forgetId(id: number): void {
    if (id === 0) return;
    this.idToNode.delete(id);
  }

  /** Resets all mappings (used when starting a new epoch). */
  reset(doc?: Document): void {
    this.idToNode.clear();
    this.nextId = 1;
    if (doc) {
      this.bindRoot(doc);
    }
  }
}

export class SheetRegistry {
  private readonly sheetToId = new WeakMap<CSSStyleSheet, number>();
  private readonly idToSheet = new Map<number, WeakRef<CSSStyleSheet> | CSSStyleSheet>();
  private nextId = 1;

  getOrCreate(sheet: CSSStyleSheet): number {
    const existing = this.sheetToId.get(sheet);
    if (existing !== undefined) {
      if (!this.idToSheet.has(existing)) {
        this.idToSheet.set(existing, makeRef(sheet));
      }
      return existing;
    }
    const id = this.nextId;
    this.nextId = id >= MAX_U32 ? 1 : id + 1;
    this.sheetToId.set(sheet, id);
    this.idToSheet.set(id, makeRef(sheet));
    return id;
  }

  getId(sheet: CSSStyleSheet): number | undefined {
    return this.sheetToId.get(sheet);
  }

  getSheet(id: number): CSSStyleSheet | undefined {
    const ref = this.idToSheet.get(id);
    if (ref === undefined) return undefined;
    const sheet = deref(ref);
    if (!sheet) {
      this.idToSheet.delete(id);
      return undefined;
    }
    return sheet;
  }

  reset(): void {
    this.idToSheet.clear();
    this.nextId = 1;
  }
}
