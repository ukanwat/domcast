import type {
  DcastDocument,
  DcastEvent,
  DomNode,
  FrameSnapshot,
  InpPayload,
  KfPayload,
  LogPayload,
  MutPayload,
  NetPayload,
  PtrPayload,
} from "@domcast/player";

export const DEFAULT_REDACTION_PLACEHOLDER = "[REDACTED]";
export const BLUR_CLASS_NAME = "dc-redacted-blur";
export const BLUR_STYLE_ID = 890001;
const BLUR_CSS = `.${BLUR_CLASS_NAME}{filter:blur(8px)!important;user-select:none!important;-webkit-user-select:none!important;}`;

export type RedactAction = "redact" | "blur" | "remove";

export interface RedactionRule {
  id: string;
  action: RedactAction;
  /** Optional exact DOM node ID (within its epoch or all epochs if epoch omitted) */
  nodeId?: number;
  epoch?: number;
  /** Optional CSS selector matched retroactively across all keyframes & mutations */
  selector?: string;
  /** Replacement text for "redact" mode */
  placeholder?: string;
  /** Human-readable label shown in the Studio redaction list */
  label?: string;
}

export type PiiKind = "email" | "jwt" | "api_key" | "credit_card";

export interface PiiFinding {
  kind: PiiKind;
  location: string;
  tMs: number;
  nodeId?: number;
  preview: string;
}

export interface RedactionReport {
  rulesApplied: number;
  nodesMatched: number;
  textNodesRedacted: number;
  attrsRedacted: number;
  inputsRedacted: number;
  eventsModified: number;
}

export interface PiiRedactionResult {
  doc: DcastDocument;
  findings: PiiFinding[];
  replacements: number;
}

// Parity with crates/domcast-opt/src/patch.rs
const EMAIL_RE = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g;
const JWT_RE = /eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/g;
const API_KEY_RE =
  /\b(?:sk-[A-Za-z0-9_-]{16,}|ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16})\b/g;
const CARD_CANDIDATE_RE = /\b(?:\d[ -]*?){13,19}\b/g;

const REDACT_SENSITIVE_ATTRS = new Set([
  "value",
  "placeholder",
  "title",
  "aria-label",
  "alt",
  "data-email",
  "data-user",
  "data-token",
]);

function cloneDoc<T>(val: T): T {
  if (typeof structuredClone === "function") {
    return structuredClone(val);
  }
  return JSON.parse(JSON.stringify(val)) as T;
}

function luhnCheck(digits: string): boolean {
  let sum = 0;
  let alt = false;
  for (let i = digits.length - 1; i >= 0; i--) {
    let d = digits.charCodeAt(i) - 48;
    if (d < 0 || d > 9) return false;
    if (alt) {
      d *= 2;
      if (d > 9) d -= 9;
    }
    sum += d;
    alt = !alt;
  }
  return sum > 0 && sum % 10 === 0;
}

function maskPreview(s: string): string {
  if (s.length <= 6) return "***";
  return `${s.slice(0, 3)}***${s.slice(-2)}`;
}

function scanStringPii(
  tMs: number,
  nodeId: number | undefined,
  location: string,
  text: string,
  out: PiiFinding[],
): void {
  if (!text) return;
  for (const m of text.matchAll(EMAIL_RE)) {
    out.push({ kind: "email", location, tMs, nodeId, preview: maskPreview(m[0]) });
  }
  for (const m of text.matchAll(JWT_RE)) {
    out.push({ kind: "jwt", location, tMs, nodeId, preview: maskPreview(m[0]) });
  }
  for (const m of text.matchAll(API_KEY_RE)) {
    out.push({ kind: "api_key", location, tMs, nodeId, preview: maskPreview(m[0]) });
  }
  for (const m of text.matchAll(CARD_CANDIDATE_RE)) {
    const digits = m[0].replace(/[^0-9]/g, "");
    if (digits.length >= 13 && digits.length <= 19 && luhnCheck(digits)) {
      out.push({ kind: "credit_card", location, tMs, nodeId, preview: maskPreview(digits) });
    }
  }
}

function replaceStringPii(
  text: string,
  placeholder: string,
): { text: string; count: number } {
  let count = 0;
  let out = text;

  out = out.replace(JWT_RE, () => {
    count++;
    return placeholder;
  });
  out = out.replace(API_KEY_RE, () => {
    count++;
    return placeholder;
  });
  out = out.replace(EMAIL_RE, () => {
    count++;
    return placeholder;
  });
  out = out.replace(CARD_CANDIDATE_RE, (match) => {
    const digits = match.replace(/[^0-9]/g, "");
    if (digits.length >= 13 && digits.length <= 19 && luhnCheck(digits)) {
      count++;
      return placeholder;
    }
    return match;
  });

  return { text: out, count };
}

type TextNode = [number, "#t", string];
type ShadowNode = [number, "#s", "open" | "closed", number[]?, DomNode[]?];
type FrameNode = [number, "#f", FrameSnapshot];
type ElementNode = [number, string, Record<string, string>?, DomNode[]?, ("svg" | "math")?];

function scanNodePii(tMs: number, node: DomNode, out: PiiFinding[]): void {
  const tag = node[1];
  if (tag === "#t") {
    const tNode = node as TextNode;
    scanStringPii(tMs, tNode[0], "dom.text", tNode[2], out);
    return;
  }
  if (tag === "#d" || tag === "#c") return;
  if (tag === "#s") {
    const sNode = node as ShadowNode;
    if (sNode[4]) {
      for (const ch of sNode[4]) scanNodePii(tMs, ch, out);
    }
    return;
  }
  if (tag === "#f") {
    scanNodePii(tMs, (node as FrameNode)[2].tree, out);
    return;
  }
  const elNode = node as ElementNode;
  const id = elNode[0];
  const attrs = elNode[2];
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      scanStringPii(tMs, id, `dom.attr[${k}]`, v, out);
    }
  }
  const children = elNode[3];
  if (children) {
    for (const ch of children) scanNodePii(tMs, ch, out);
  }
}

/**
 * Scan an entire `.dcast` timeline for emails, JWTs, API keys, and Luhn-valid credit cards.
 */
export function scanPii(doc: DcastDocument): PiiFinding[] {
  const findings: PiiFinding[] = [];
  for (const ev of doc.events) {
    const [t, code, payload] = ev;
    switch (code) {
      case "kf": {
        const kf = payload as KfPayload;
        scanNodePii(t, kf.frame.tree, findings);
        if (kf.frame.inputs) {
          for (const inp of kf.frame.inputs) {
            if (inp.val) scanStringPii(t, inp.id, "input.val", inp.val, findings);
          }
        }
        break;
      }
      case "mut": {
        const m = payload as MutPayload;
        if (m.add) {
          for (const entry of m.add) scanNodePii(t, entry.n, findings);
        }
        if (m.txt) {
          for (const [id, txt] of m.txt) scanStringPii(t, id, "mut.txt", txt, findings);
        }
        if (m.attr) {
          for (const [id, name, val] of m.attr) {
            if (val) scanStringPii(t, id, `mut.attr[${name}]`, val, findings);
          }
        }
        break;
      }
      case "inp": {
        const inp = payload as InpPayload;
        if (inp.val) scanStringPii(t, inp.id, "inp.val", inp.val, findings);
        break;
      }
      case "log": {
        const log = payload as LogPayload;
        scanStringPii(t, undefined, "console.log", log.text, findings);
        break;
      }
      case "net": {
        const net = payload as NetPayload;
        scanStringPii(t, undefined, "net.url", net.url, findings);
        if (net.reqBody) scanStringPii(t, undefined, "net.reqBody", net.reqBody, findings);
        if (net.resBody) scanStringPii(t, undefined, "net.resBody", net.resBody, findings);
        break;
      }
    }
  }
  return findings;
}

/**
 * Automatically detect and redact all PII (emails, JWTs, API keys, Luhn credit cards)
 * across every keyframe, mutation, input, console log, and network event.
 * Never mutates the input document.
 */
export function autoRedactPii(
  input: DcastDocument,
  placeholder = DEFAULT_REDACTION_PLACEHOLDER,
): PiiRedactionResult {
  const findings = scanPii(input);
  const doc = cloneDoc(input);
  let replacements = 0;

  const patchNode = (node: DomNode): void => {
    const tag = node[1];
    if (tag === "#t") {
      const tNode = node as TextNode;
      const res = replaceStringPii(tNode[2], placeholder);
      if (res.count > 0) {
        tNode[2] = res.text;
        replacements += res.count;
      }
      return;
    }
    if (tag === "#d" || tag === "#c") return;
    if (tag === "#s") {
      const sNode = node as ShadowNode;
      if (sNode[4]) {
        for (const ch of sNode[4]) patchNode(ch);
      }
      return;
    }
    if (tag === "#f") {
      patchNode((node as FrameNode)[2].tree);
      return;
    }
    const elNode = node as ElementNode;
    const attrs = elNode[2];
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        const res = replaceStringPii(v, placeholder);
        if (res.count > 0) {
          attrs[k] = res.text;
          replacements += res.count;
        }
      }
    }
    const children = elNode[3];
    if (children) {
      for (const ch of children) patchNode(ch);
    }
  };

  for (const ev of doc.events) {
    const [, code, payload] = ev;
    switch (code) {
      case "kf": {
        const kf = payload as KfPayload;
        patchNode(kf.frame.tree);
        if (kf.frame.inputs) {
          for (const inp of kf.frame.inputs) {
            if (inp.val) {
              const res = replaceStringPii(inp.val, placeholder);
              if (res.count > 0) {
                inp.val = res.text;
                replacements += res.count;
              }
            }
          }
        }
        break;
      }
      case "mut": {
        const m = payload as MutPayload;
        if (m.add) {
          for (const entry of m.add) patchNode(entry.n);
        }
        if (m.txt) {
          for (const entry of m.txt) {
            const res = replaceStringPii(entry[1], placeholder);
            if (res.count > 0) {
              entry[1] = res.text;
              replacements += res.count;
            }
          }
        }
        if (m.attr) {
          for (const entry of m.attr) {
            if (entry[2] !== null) {
              const res = replaceStringPii(entry[2], placeholder);
              if (res.count > 0) {
                entry[2] = res.text;
                replacements += res.count;
              }
            }
          }
        }
        break;
      }
      case "inp": {
        const inp = payload as InpPayload;
        if (inp.val) {
          const res = replaceStringPii(inp.val, placeholder);
          if (res.count > 0) {
            inp.val = res.text;
            replacements += res.count;
          }
        }
        break;
      }
      case "log": {
        const log = payload as LogPayload;
        const res = replaceStringPii(log.text, placeholder);
        if (res.count > 0) {
          log.text = res.text;
          replacements += res.count;
        }
        break;
      }
      case "net": {
        const net = payload as NetPayload;
        const rUrl = replaceStringPii(net.url, placeholder);
        if (rUrl.count > 0) {
          net.url = rUrl.text;
          replacements += rUrl.count;
        }
        if (net.reqBody) {
          const r = replaceStringPii(net.reqBody, placeholder);
          if (r.count > 0) {
            net.reqBody = r.text;
            replacements += r.count;
          }
        }
        if (net.resBody) {
          const r = replaceStringPii(net.resBody, placeholder);
          if (r.count > 0) {
            net.resBody = r.text;
            replacements += r.count;
          }
        }
        break;
      }
      case "ptr": {
        const ptr = payload as PtrPayload;
        if (ptr.label) {
          const r = replaceStringPii(ptr.label, placeholder);
          if (r.count > 0) {
            ptr.label = r.text;
            replacements += r.count;
          }
        }
        break;
      }
    }
  }

  return { doc, findings, replacements };
}

// ---------------------------------------------------------------------------
// Pure-TS CSS selector matcher over DomNode trees (works in SW, browser, Node)
// ---------------------------------------------------------------------------

interface ParsedSimpleSelector {
  tag?: string;
  id?: string;
  classes: string[];
  attrs: Array<{ name: string; op?: string; value?: string }>;
  nthOfType?: number;
}

interface ParsedCompound {
  combinator: " " | ">" | null;
  simple: ParsedSimpleSelector;
}

function parseSimpleSelector(part: string): ParsedSimpleSelector {
  const simple: ParsedSimpleSelector = { classes: [], attrs: [] };
  let rest = part.trim();

  // :nth-of-type(N)
  rest = rest.replace(/:nth-of-type\(\s*(\d+)\s*\)/i, (_, n: string) => {
    simple.nthOfType = parseInt(n, 10);
    return "";
  });

  // [attr], [attr="val"], [attr^=val], etc.
  rest = rest.replace(
    /\[\s*([a-zA-Z0-9_:-]+)(?:\s*([*^$|~]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\s*\]/g,
    (_, name: string, op?: string, dq?: string, sq?: string, uq?: string) => {
      simple.attrs.push({ name: name.toLowerCase(), op, value: dq ?? sq ?? uq?.trim() });
      return "";
    },
  );

  // #id
  rest = rest.replace(/#([a-zA-Z0-9_-]+)/g, (_, id: string) => {
    simple.id = id;
    return "";
  });

  // .class
  rest = rest.replace(/\.([a-zA-Z0-9_-]+)/g, (_, cls: string) => {
    simple.classes.push(cls);
    return "";
  });

  const tag = rest.trim().toLowerCase();
  if (tag && tag !== "*") {
    simple.tag = tag;
  }
  return simple;
}

function parseSelector(selector: string): ParsedCompound[] {
  const groups = selector
    .trim()
    .split(/\s*(>)\s*|\s+/)
    .filter((tok) => tok !== undefined && tok.length > 0);

  const out: ParsedCompound[] = [];
  let nextComb: " " | ">" | null = null;
  for (const tok of groups) {
    if (tok === ">") {
      nextComb = ">";
      continue;
    }
    out.push({
      combinator: out.length === 0 ? null : nextComb ?? " ",
      simple: parseSimpleSelector(tok),
    });
    nextComb = null;
  }
  return out;
}

function isElementNode(node: DomNode): node is [number, string, Record<string, string>?, DomNode[]?, ("svg" | "math")?] {
  return !node[1].startsWith("#");
}

function matchesSimple(
  node: DomNode,
  simple: ParsedSimpleSelector,
  siblingIndexOfType: number,
): boolean {
  if (!isElementNode(node)) return false;
  const tag = node[1].toLowerCase();
  const attrs = node[2] ?? {};

  if (simple.tag && tag !== simple.tag) return false;
  if (simple.id && attrs.id !== simple.id) return false;
  if (simple.classes.length > 0) {
    const clsSet = new Set((attrs.class ?? "").split(/\s+/).filter(Boolean));
    for (const c of simple.classes) {
      if (!clsSet.has(c)) return false;
    }
  }
  for (const attr of simple.attrs) {
    const entry = Object.entries(attrs).find(([k]) => k.toLowerCase() === attr.name);
    if (!entry) return false;
    const val = entry[1];
    if (attr.op && attr.value !== undefined) {
      if (attr.op === "=" && val !== attr.value) return false;
      if (attr.op === "^=" && !val.startsWith(attr.value)) return false;
      if (attr.op === "$=" && !val.endsWith(attr.value)) return false;
      if (attr.op === "*=" && !val.includes(attr.value)) return false;
      if (attr.op === "~=" && !val.split(/\s+/).includes(attr.value)) return false;
    }
  }
  if (simple.nthOfType !== undefined && siblingIndexOfType !== simple.nthOfType) {
    return false;
  }
  return true;
}

function matchesSelectorList(
  ancestors: Array<{ node: DomNode; idxOfType: number }>,
  current: { node: DomNode; idxOfType: number },
  selectorList: string,
): boolean {
  const parts = selectorList.split(",").map((s) => s.trim()).filter(Boolean);
  for (const sel of parts) {
    const chain = parseSelector(sel);
    if (chain.length === 0) continue;
    if (matchChain(ancestors, current, chain, chain.length - 1)) {
      return true;
    }
  }
  return false;
}

function matchChain(
  ancestors: Array<{ node: DomNode; idxOfType: number }>,
  current: { node: DomNode; idxOfType: number },
  chain: ParsedCompound[],
  chainIdx: number,
): boolean {
  const item = chain[chainIdx];
  if (!matchesSimple(current.node, item.simple, current.idxOfType)) {
    return false;
  }
  if (chainIdx === 0) return true;
  if (item.combinator === ">") {
    if (ancestors.length === 0) return false;
    const parent = ancestors[ancestors.length - 1];
    return matchChain(ancestors.slice(0, -1), parent, chain, chainIdx - 1);
  }
  // Descendant combinator
  for (let i = ancestors.length - 1; i >= 0; i--) {
    if (matchChain(ancestors.slice(0, i), ancestors[i], chain, chainIdx - 1)) {
      return true;
    }
  }
  return false;
}

function addBlurClass(node: [number, string, Record<string, string>?, DomNode[]?, ("svg" | "math")?]): void {
  const attrs = node[2] ?? {};
  const existing = (attrs.class ?? "").split(/\s+/).filter(Boolean);
  if (!existing.includes(BLUR_CLASS_NAME)) {
    existing.push(BLUR_CLASS_NAME);
  }
  attrs.class = existing.join(" ");
  node[2] = attrs;
}

function collectSubtreeIds(node: DomNode, out: Set<number>): void {
  out.add(node[0]);
  const tag = node[1];
  if (tag === "#d" || tag === "#t" || tag === "#c") return;
  if (tag === "#s") {
    const sNode = node as ShadowNode;
    if (sNode[4]) {
      for (const ch of sNode[4]) collectSubtreeIds(ch, out);
    }
    return;
  }
  if (tag === "#f") {
    collectSubtreeIds((node as FrameNode)[2].tree, out);
    return;
  }
  const elNode = node as ElementNode;
  if (elNode[3]) {
    for (const ch of elNode[3]) collectSubtreeIds(ch, out);
  }
}

function redactSubtreeContent(
  node: DomNode,
  placeholder: string,
  redactedIds: Set<number>,
  report: RedactionReport,
): void {
  redactedIds.add(node[0]);
  const tag = node[1];
  if (tag === "#t") {
    const tNode = node as TextNode;
    if (tNode[2].trim().length > 0 && tNode[2] !== placeholder) {
      tNode[2] = placeholder;
      report.textNodesRedacted++;
    }
    return;
  }
  if (tag === "#d" || tag === "#c") return;
  if (tag === "#s") {
    const sNode = node as ShadowNode;
    if (sNode[4]) {
      for (const ch of sNode[4]) redactSubtreeContent(ch, placeholder, redactedIds, report);
    }
    return;
  }
  if (tag === "#f") {
    redactSubtreeContent((node as FrameNode)[2].tree, placeholder, redactedIds, report);
    return;
  }
  const elNode = node as ElementNode;
  const attrs = elNode[2];
  if (attrs) {
    for (const key of Object.keys(attrs)) {
      if (REDACT_SENSITIVE_ATTRS.has(key.toLowerCase())) {
        attrs[key] = placeholder;
        report.attrsRedacted++;
      }
    }
  }
  const children = elNode[3];
  if (children) {
    for (const ch of children) redactSubtreeContent(ch, placeholder, redactedIds, report);
  } else if (tag.toLowerCase() === "input" || tag.toLowerCase() === "textarea") {
    const nextAttrs = elNode[2] ?? {};
    nextAttrs.value = placeholder;
    elNode[2] = nextAttrs;
    report.attrsRedacted++;
  }
}

function ensureBlurStylesheet(frame: FrameSnapshot): void {
  if (!frame.sheets.some((s) => s.id === BLUR_STYLE_ID)) {
    frame.sheets.push({ id: BLUR_STYLE_ID, css: BLUR_CSS });
  }
}

/**
 * Retroactively apply redaction rules (`redact`, `blur`, `remove`) across ALL
 * keyframes AND incremental `mut`/`inp`/`ptr` events in the recording timeline.
 * Returns a fresh patched `DcastDocument` without mutating the input.
 */
export function applyRedactionRules(
  input: DcastDocument,
  rules: RedactionRule[],
): { doc: DcastDocument; report: RedactionReport } {
  const doc = cloneDoc(input);
  const report: RedactionReport = {
    rulesApplied: rules.length,
    nodesMatched: 0,
    textNodesRedacted: 0,
    attrsRedacted: 0,
    inputsRedacted: 0,
    eventsModified: 0,
  };
  if (rules.length === 0) return { doc, report };

  const hasBlurRule = rules.some((r) => r.action === "blur");

  // Track targeted node IDs per epoch across the ENTIRE timeline (even across keyframes!)
  const redactedByEpoch = new Map<number, { placeholder: string; ids: Set<number> }>();
  const removedByEpoch = new Map<number, Set<number>>();
  const blurredByEpoch = new Map<number, Set<number>>();
  const parentMapByEpoch = new Map<number, Map<number, number>>();

  const getSet = (map: Map<number, Set<number>>, epoch: number): Set<number> => {
    let s = map.get(epoch);
    if (!s) {
      s = new Set<number>();
      map.set(epoch, s);
    }
    return s;
  };
  const getRedacted = (epoch: number) => {
    let r = redactedByEpoch.get(epoch);
    if (!r) {
      r = { placeholder: DEFAULT_REDACTION_PLACEHOLDER, ids: new Set<number>() };
      redactedByEpoch.set(epoch, r);
    }
    return r;
  };
  const getParentMap = (epoch: number) => {
    let m = parentMapByEpoch.get(epoch);
    if (!m) {
      m = new Map<number, number>();
      parentMapByEpoch.set(epoch, m);
    }
    return m;
  };

  // Seed direct nodeId rules immediately so mutations before/after a keyframe are also covered
  const matchRule = (
    epoch: number,
    ancestors: Array<{ node: DomNode; idxOfType: number }>,
    current: { node: DomNode; idxOfType: number },
  ): RedactionRule | null => {
    for (const rule of rules) {
      if (rule.epoch !== undefined && rule.epoch !== epoch) continue;
      if (rule.nodeId !== undefined && rule.nodeId === current.node[0]) return rule;
      if (rule.selector && matchesSelectorList(ancestors, current, rule.selector)) return rule;
    }
    return null;
  };

  for (const rule of rules) {
    if (rule.nodeId === undefined) continue;
    const targetEpochs = rule.epoch !== undefined ? [rule.epoch] : [0];
    for (const ep of targetEpochs) {
      if (rule.action === "remove") getSet(removedByEpoch, ep).add(rule.nodeId);
      else if (rule.action === "blur") getSet(blurredByEpoch, ep).add(rule.nodeId);
      else {
        const red = getRedacted(ep);
        red.placeholder = rule.placeholder ?? DEFAULT_REDACTION_PLACEHOLDER;
        red.ids.add(rule.nodeId);
      }
    }
  }

  const processChildren = (
    epoch: number,
    parentId: number,
    children: DomNode[],
    ancestors: Array<{ node: DomNode; idxOfType: number }>,
  ): DomNode[] => {
    const out: DomNode[] = [];
    const tagCounts = new Map<string, number>();
    const pmap = getParentMap(epoch);

    for (const ch of children) {
      pmap.set(ch[0], parentId);
      let idxOfType = 0;
      if (isElementNode(ch)) {
        const lt = ch[1].toLowerCase();
        idxOfType = (tagCounts.get(lt) ?? 0) + 1;
        tagCounts.set(lt, idxOfType);
      }
      const res = processNode(epoch, ch, idxOfType, ancestors);
      if (res) out.push(res);
    }
    return out;
  };

  const processNode = (
    epoch: number,
    node: DomNode,
    idxOfType: number,
    ancestors: Array<{ node: DomNode; idxOfType: number }>,
  ): DomNode | null => {
    const id = node[0];
    const tag = node[1];
    const current = { node, idxOfType };
    const matched = matchRule(epoch, ancestors, current);

    if (matched?.action === "remove" || getSet(removedByEpoch, epoch).has(id)) {
      if (matched) report.nodesMatched++;
      collectSubtreeIds(node, getSet(removedByEpoch, epoch));
      return null;
    }

    if (matched?.action === "redact") {
      report.nodesMatched++;
      const placeholder = matched.placeholder ?? DEFAULT_REDACTION_PLACEHOLDER;
      const red = getRedacted(epoch);
      red.placeholder = placeholder;
      redactSubtreeContent(node, placeholder, red.ids, report);
      return node;
    }

    if (matched?.action === "blur" && isElementNode(node)) {
      report.nodesMatched++;
      getSet(blurredByEpoch, epoch).add(id);
      addBlurClass(node);
    } else if (getSet(blurredByEpoch, epoch).has(id) && isElementNode(node)) {
      addBlurClass(node);
    }

    if (tag === "#d" || tag === "#t" || tag === "#c") return node;
    if (tag === "#s") {
      const sNode = node as ShadowNode;
      if (sNode[4]) {
        sNode[4] = processChildren(epoch, id, sNode[4], ancestors);
      }
      return sNode;
    }
    if (tag === "#f") {
      const fNode = node as FrameNode;
      const processed = processNode(epoch, fNode[2].tree, 0, []);
      if (processed) fNode[2].tree = processed;
      if (hasBlurRule) ensureBlurStylesheet(fNode[2]);
      return fNode;
    }

    const elNode = node as ElementNode;
    if (elNode[3]) {
      const nextAncestors = [...ancestors, current];
      elNode[3] = processChildren(epoch, id, elNode[3], nextAncestors);
    }
    return elNode;
  };

  // Pass 1: discover all matching nodeIds across ALL keyframes AND mut.add events
  // so that even mutations emitted BEFORE a periodic keyframe get retroactively redacted!
  const discoverInFrame = (epoch: number, frame: FrameSnapshot): void => {
    const walk = (
      node: DomNode,
      idxOfType: number,
      ancestors: Array<{ node: DomNode; idxOfType: number }>,
    ): void => {
      const id = node[0];
      const tag = node[1];
      const current = { node, idxOfType };
      const matched = matchRule(epoch, ancestors, current);
      if (matched) {
        if (matched.action === "remove") {
          collectSubtreeIds(node, getSet(removedByEpoch, epoch));
        } else if (matched.action === "blur") {
          getSet(blurredByEpoch, epoch).add(id);
        } else {
          const red = getRedacted(epoch);
          red.placeholder = matched.placeholder ?? DEFAULT_REDACTION_PLACEHOLDER;
          collectSubtreeIds(node, red.ids);
        }
      }
      if (tag === "#d" || tag === "#t" || tag === "#c") return;
      if (tag === "#s") {
        const sNode = node as ShadowNode;
        if (sNode[4]) {
          const counts = new Map<string, number>();
          for (const ch of sNode[4]) {
            let i = 0;
            if (isElementNode(ch)) {
              const lt = ch[1].toLowerCase();
              i = (counts.get(lt) ?? 0) + 1;
              counts.set(lt, i);
            }
            walk(ch, i, ancestors);
          }
        }
        return;
      }
      if (tag === "#f") {
        walk((node as FrameNode)[2].tree, 0, []);
        return;
      }
      const elNode = node as ElementNode;
      if (elNode[3]) {
        const counts = new Map<string, number>();
        const nextAnc = [...ancestors, current];
        for (const ch of elNode[3]) {
          let i = 0;
          if (isElementNode(ch)) {
            const lt = ch[1].toLowerCase();
            i = (counts.get(lt) ?? 0) + 1;
            counts.set(lt, i);
          }
          walk(ch, i, nextAnc);
        }
      }
    };
    walk(frame.tree, 0, []);
  };

  for (const ev of doc.events) {
    if (ev[1] === "kf") {
      discoverInFrame(ev[2].epoch, ev[2].frame);
    } else if (ev[1] === "mut") {
      const m = ev[2];
      if (!m.add) continue;
      const pmap = getParentMap(m.epoch);
      for (const entry of m.add) {
        pmap.set(entry.n[0], entry.p);
        const matched = matchRule(m.epoch, [], { node: entry.n, idxOfType: 0 });
        if (matched) {
          if (matched.action === "remove") {
            collectSubtreeIds(entry.n, getSet(removedByEpoch, m.epoch));
          } else if (matched.action === "blur") {
            getSet(blurredByEpoch, m.epoch).add(entry.n[0]);
          } else {
            const red = getRedacted(m.epoch);
            red.placeholder = matched.placeholder ?? DEFAULT_REDACTION_PLACEHOLDER;
            collectSubtreeIds(entry.n, red.ids);
          }
        }
      }
    }
  }

  // Helper to check if a node or any recorded ancestor is in a set
  const hasAncestorIn = (epoch: number, id: number, set: Set<number>): boolean => {
    if (set.has(id)) return true;
    const pmap = getParentMap(epoch);
    let cur: number | undefined = id;
    let guard = 0;
    while (cur !== undefined && guard++ < 256) {
      cur = pmap.get(cur);
      if (cur !== undefined && set.has(cur)) return true;
    }
    return false;
  };

  // Pass 2: apply redaction/blur/removal retroactively across ALL events
  const nextEvents: DcastEvent[] = [];
  for (const ev of doc.events) {
    const [t, code, payload] = ev;
    if (code === "kf") {
      const kf = payload as KfPayload;
      const epoch = kf.epoch;
      if (hasBlurRule) ensureBlurStylesheet(kf.frame);
      const nextTree = processNode(epoch, kf.frame.tree, 0, []);
      if (nextTree) kf.frame.tree = nextTree;

      const red = getRedacted(epoch);
      const rem = getSet(removedByEpoch, epoch);
      if (kf.frame.inputs) {
        kf.frame.inputs = kf.frame.inputs
          .filter((inp) => !rem.has(inp.id))
          .map((inp) => {
            if (red.ids.has(inp.id) && inp.val !== undefined) {
              report.inputsRedacted++;
              return { ...inp, val: red.placeholder };
            }
            return inp;
          });
      }
      report.eventsModified++;
      nextEvents.push(ev);
      continue;
    }

    if (code === "mut") {
      const m = payload as MutPayload;
      const epoch = m.epoch;
      const red = getRedacted(epoch);
      const rem = getSet(removedByEpoch, epoch);
      const blur = getSet(blurredByEpoch, epoch);
      let modified = false;

      if (m.add) {
        const cleanAdd: NonNullable<MutPayload["add"]> = [];
        for (const entry of m.add) {
          if (hasAncestorIn(epoch, entry.p, rem)) {
            collectSubtreeIds(entry.n, rem);
            modified = true;
            continue;
          }
          const processed = processNode(epoch, entry.n, 0, []);
          if (!processed) {
            modified = true;
            continue;
          }
          if (hasAncestorIn(epoch, entry.p, red.ids)) {
            redactSubtreeContent(processed, red.placeholder, red.ids, report);
            modified = true;
          }
          if (blur.has(processed[0]) && isElementNode(processed)) {
            addBlurClass(processed);
            modified = true;
          }
          cleanAdd.push({ ...entry, n: processed });
        }
        m.add = cleanAdd.length > 0 ? cleanAdd : undefined;
      }

      if (m.txt) {
        const cleanTxt: Array<[number, string]> = [];
        for (const [id, text] of m.txt) {
          if (hasAncestorIn(epoch, id, rem)) {
            modified = true;
            continue;
          }
          if (hasAncestorIn(epoch, id, red.ids)) {
            cleanTxt.push([id, red.placeholder]);
            report.textNodesRedacted++;
            modified = true;
          } else {
            cleanTxt.push([id, text]);
          }
        }
        m.txt = cleanTxt.length > 0 ? cleanTxt : undefined;
      }

      if (m.attr) {
        const cleanAttr: Array<[number, string, string | null]> = [];
        for (const [id, name, val] of m.attr) {
          if (hasAncestorIn(epoch, id, rem)) {
            modified = true;
            continue;
          }
          if (blur.has(id) && name.toLowerCase() === "class" && val !== null) {
            const parts = val.split(/\s+/).filter(Boolean);
            if (!parts.includes(BLUR_CLASS_NAME)) parts.push(BLUR_CLASS_NAME);
            cleanAttr.push([id, name, parts.join(" ")]);
            modified = true;
          } else if (
            hasAncestorIn(epoch, id, red.ids) &&
            val !== null &&
            REDACT_SENSITIVE_ATTRS.has(name.toLowerCase())
          ) {
            cleanAttr.push([id, name, red.placeholder]);
            report.attrsRedacted++;
            modified = true;
          } else {
            cleanAttr.push([id, name, val]);
          }
        }
        m.attr = cleanAttr.length > 0 ? cleanAttr : undefined;
      }

      if (m.rem) {
        m.rem = m.rem.filter((id) => !rem.has(id));
        if (m.rem.length === 0) m.rem = undefined;
      }

      if (modified) report.eventsModified++;
      if (m.add || m.rem || m.txt || m.attr || m.top) {
        nextEvents.push([t, "mut", m]);
      }
      continue;
    }

    if (code === "inp") {
      const inp = payload as InpPayload;
      const epoch = inp.epoch;
      const rem = getSet(removedByEpoch, epoch);
      const red = getRedacted(epoch);
      if (hasAncestorIn(epoch, inp.id, rem)) {
        report.eventsModified++;
        continue;
      }
      if (hasAncestorIn(epoch, inp.id, red.ids) && inp.val !== undefined) {
        inp.val = red.placeholder;
        report.inputsRedacted++;
        report.eventsModified++;
      }
      nextEvents.push([t, "inp", inp]);
      continue;
    }

    if (code === "ptr") {
      const ptr = payload as PtrPayload;
      const red = getRedacted(ptr.epoch);
      const rem = getSet(removedByEpoch, ptr.epoch);
      if (ptr.id !== undefined && (rem.has(ptr.id) || red.ids.has(ptr.id))) {
        if (ptr.label) {
          ptr.label = red.placeholder;
          report.eventsModified++;
        }
      }
      nextEvents.push([t, "ptr", ptr]);
      continue;
    }

    nextEvents.push(ev);
  }

  doc.events = nextEvents;
  return { doc, report };
}

/**
 * Compute a stable, human-readable CSS selector for an element inside a live iframe Document
 * so Studio can create persistent retroactive redaction rules across keyframes.
 */
export function buildStableSelector(el: Element): string {
  if (el.id && /^[A-Za-z][A-Za-z0-9_-]*$/.test(el.id)) {
    return `#${el.id}`;
  }
  const testId = el.getAttribute("data-testid") || el.getAttribute("data-test-id");
  if (testId) {
    return `[data-testid="${testId.replace(/"/g, '\\"')}"]`;
  }
  const segments: string[] = [];
  let cur: Element | null = el;
  let depth = 0;
  while (cur && cur.nodeType === 1 && depth < 6) {
    const tag = cur.tagName.toLowerCase();
    if (tag === "html" || tag === "body") {
      segments.unshift(tag);
      break;
    }
    if (cur.id && /^[A-Za-z][A-Za-z0-9_-]*$/.test(cur.id)) {
      segments.unshift(`#${cur.id}`);
      break;
    }
    let idx = 1;
    let sib = cur.previousElementSibling;
    while (sib) {
      if (sib.tagName.toLowerCase() === tag) idx++;
      sib = sib.previousElementSibling;
    }
    segments.unshift(`${tag}:nth-of-type(${idx})`);
    cur = cur.parentElement;
    depth++;
  }
  return segments.join(" > ");
}
