// Parity: every operation run through the `domcast` CLI and through @domcast/core (wasm, in
// Node) must give byte-identical archives and JSON-identical reports on the same input.
//
// The CLI binary comes from DOMCAST_CLI, or is built with `cargo build -p domcast-cli`.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";
import { documentJson } from "../../player/dist/extras.js";
import * as core from "../lib/node.js";
import { opt } from "../lib/opt.node.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");
const fixtures = join(here, "fixtures");
const work = mkdtempSync(join(tmpdir(), "domcast-core-parity-"));
const emptyConfig = join(work, "empty.toml");
writeFileSync(emptyConfig, "");

let cli;
before(() => {
  cli = process.env.DOMCAST_CLI;
  if (!cli) {
    execFileSync("cargo", ["build", "-q", "-p", "domcast-cli"], { cwd: repo, stdio: "inherit" });
    cli = join(repo, "target", "debug", "domcast");
  }
});

/** Runs the CLI in JSON mode from an empty cwd with an empty config; returns { code, json }. */
function run(...args) {
  const env = { ...process.env };
  delete env.DOMCAST_FORMAT;
  const r = spawnSync(cli, ["--json", "--force", "--config", emptyConfig, ...args], {
    cwd: work,
    env,
    encoding: "utf8",
  });
  let json = null;
  try {
    json = JSON.parse(r.stdout);
  } catch {
    // not every failure prints JSON
  }
  return { code: r.status, json, stderr: r.stderr };
}

function ok(...args) {
  const r = run(...args);
  assert.equal(r.code, 0, `domcast ${args.join(" ")} failed: ${r.stderr}\n${JSON.stringify(r.json)}`);
  return r.json;
}

let seq = 0;
const tmp = (name) => join(work, `${seq++}-${name}`);

function sameBytes(actual, expected, what) {
  const a = Buffer.from(actual);
  const e = Buffer.from(expected);
  assert.ok(a.equals(e), `${what}: wasm ${a.length} B vs CLI ${e.length} B differ`);
}

function walk(node, fn) {
  if (!Array.isArray(node)) return;
  fn(node);
  const kids = node[3];
  if (Array.isArray(kids)) for (const k of kids) walk(k, fn);
}

/** A recorded fixture extended with the event kinds the recordings lack. */
async function synthetic() {
  const src = readFileSync(join(fixtures, "todo.dcast"));
  const { doc, assets, flags } = await core.decode(src);
  let inputId;
  walk(doc.events[0][2].frame.tree, (n) => {
    if (n[2]?.id === "title") inputId = n[0];
  });
  assert.ok(inputId, "todo fixture has the #title input");
  const end = doc.meta.durationMs;
  doc.meta.markers = [{ t: 500, name: "typed", label: "Typed a title" }];
  doc.events.push(
    [400, "ptr", { epoch: 0, k: "c", x: 120.5, y: 88, id: inputId, label: "title" }],
    [500, "mark", { name: "typed", label: "Typed a title" }],
    [600, "inp", { epoch: 0, id: inputId, val: "dave@example.net 5500 0000 0000 0004" }],
    [700, "log", { lvl: "error", text: "boom: key ghp_1234567890abcdefghij123456" }],
    [800, "net", { method: "POST", url: "https://api.example.com/v1/login?u=erin@example.com", status: 500, durMs: 41, reqBody: "{\"token\":\"AKIAIOSFODNN7EXAMPLE\"}" }],
    [end - 10, "log", { lvl: "warn", text: "slow frame" }],
  );
  doc.events.sort((a, b) => a[0] - b[0]);
  return core.encode(doc, assets, { flags });
}

/** todo.dcast with a real TrueType web font, so `opt` exercises font subsetting. */
async function withFont(fontPath) {
  const { doc, assets, flags } = await core.decode(readFileSync(join(fixtures, "todo.dcast")));
  const font = readFileSync(fontPath);
  const hash = createHash("sha256").update(font).digest("hex").slice(0, 16);
  assets.set(hash, font);
  doc.assets[hash] = { off: 0, len: font.length, mime: "font/ttf" };
  doc.events[0][2].frame.sheets.push({
    id: 90001,
    css: `@font-face { font-family: "Fixture Mono"; src: url(dcast://a/${hash}); } body { font-family: "Fixture Mono"; }`,
  });
  return core.encode(doc, assets, { flags });
}
const SYSTEM_FONT = "/System/Library/Fonts/Supplemental/Andale Mono.ttf";

const files = {};
before(async () => {
  for (const name of ["todo", "dashboard", "nav", "article"]) files[name] = join(fixtures, `${name}.dcast`);
  const syn = tmp("synthetic.dcast");
  writeFileSync(syn, await synthetic());
  files.synthetic = syn;
});

const bytesOf = (name) => readFileSync(files[name]);
const NAMES = ["todo", "dashboard", "nav", "article", "synthetic"];

/** Every recording in the repo, and those in `DOMCAST_RECORDINGS` (a directory), if set. */
function recordings() {
  const out = [];
  const visit = (dir) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const p = join(dir, e.name);
      if (e.isDirectory()) ["node_modules", "vendor", "target", "dist"].includes(e.name) || visit(p);
      else if (e.name.endsWith(".dcast") && e.name !== "bomb.dcast") out.push(p);
    }
  };
  for (const d of ["crates", "packages", "site/public/rec"]) visit(join(repo, d));
  if (process.env.DOMCAST_RECORDINGS) visit(process.env.DOMCAST_RECORDINGS);
  return out;
}

test("the player's decoder gives back the JSON the Rust encoder was given, on every recording", async () => {
  const all = recordings();
  assert.ok(all.length > 15, `found only ${all.length}`);
  for (const f of all) {
    const { doc, assets, flags } = await core.decode(readFileSync(f));
    const s = Buffer.from(await core.encode(doc, assets, { flags }));
    const j = Buffer.from(await core.encode(doc, assets, { flags, timeline: "json" }));
    assert.equal(s.readUInt16LE(14), 1, `${f}: structured`);
    assert.equal(j.readUInt16LE(14), 0, `${f}: JSON`);
    const json = gunzipSync(j.subarray(16, 16 + j.readUInt32LE(8)));
    assert.ok(Buffer.from(await documentJson(s)).equals(json), `${f}: the JSON differs`);
  }
});

describe("decode / encode", () => {
  for (const name of NAMES) {
    test(`${name}: decode matches the file's JSON and encode round-trips byte-identically`, async () => {
      const bytes = bytesOf(name);
      const { doc, flags, assets } = await core.decode(bytes);
      const metaLen = bytes.readUInt32LE(8);
      assert.equal(flags, bytes.readUInt32LE(12));
      // In memory, stylesheet text is inline (SCHEMA.md §3.1): the file's JSON holds it as
      // `text/css` assets, so meta and the event sequence match, and the bytes below prove
      // nothing else changed.
      const file = JSON.parse(await documentJson(bytes));
      assert.deepEqual(doc.meta, file.meta);
      assert.deepEqual(doc.events.map((e) => [e[0], e[1]]), file.events.map((e) => [e[0], e[1]]));
      assert.equal(assets.size, Object.keys(doc.assets).length);
      const structured = flags & 0x10000;
      const back = await core.encode(doc, assets, { flags, timeline: structured ? "structured" : "json" });
      sameBytes(back, bytes, "encode(decode(x))");
      // The other encoding holds the same JSON, as the player's own decoder reads it.
      const other = await core.encode(doc, assets, { flags, timeline: structured ? "json" : "structured" });
      assert.equal(await documentJson(other), await documentJson(bytes));
      // The CLI re-encodes what wasm wrote without changes (verify sees a valid archive).
      assert.equal(ok("verify", files[name]).ok, true);
    });
  }
});

describe("inspect", () => {
  for (const name of NAMES) {
    test(`${name}: summary, --fields, and --at variants`, async () => {
      const bytes = bytesOf(name);
      const f = files[name];
      assert.deepEqual(await core.inspect(bytes), ok("inspect", f));
      assert.deepEqual(
        await core.inspect(bytes, { fields: "meta,errors,network,stats" }),
        ok("inspect", f, "--fields", "meta,errors,network,stats"),
      );
      const dur = (await core.inspect(bytes)).duration_ms;
      for (const at of [0, Math.floor(dur / 2), dur]) {
        const t = `${at}ms`;
        assert.deepEqual(await core.inspect(bytes, { at }), ok("inspect", f, "--at", t), `--at ${t}`);
        assert.deepEqual(
          await core.inspect(bytes, { at, depth: 3, maxChars: 600 }),
          ok("inspect", f, "--at", t, "--depth", "3", "--max-chars", "600"),
        );
        assert.deepEqual(
          await core.inspect(bytes, { at, raw: true, maxChars: 2000 }),
          ok("inspect", f, "--at", t, "--raw-html", "--max-chars", "2000"),
        );
        assert.deepEqual(
          await core.inspect(bytes, { at, selector: "body > *" }),
          ok("inspect", f, "--at", t, "--selector", "body > *"),
        );
      }
    });
  }

  test("error codes match the CLI", async () => {
    const bytes = bytesOf("todo");
    const cases = [
      [{ at: 1000, selector: "#does-not-exist" }, ["--at", "1000ms", "--selector", "#does-not-exist"]],
      [{ at: 1000, selector: "div[[" }, ["--at", "1000ms", "--selector", "div[["]],
    ];
    for (const [opts, args] of cases) {
      const r = run("inspect", files.todo, ...args);
      assert.notEqual(r.code, 0);
      await assert.rejects(core.inspect(bytes, opts), (e) => e.code === r.json.error.code);
    }
    const garbage = tmp("garbage.dcast");
    writeFileSync(garbage, "not a dcast file at all");
    const r = run("inspect", garbage);
    await assert.rejects(core.inspect(readFileSync(garbage)), (e) => e.code === r.json.error.code);
  });
});

describe("search / diff", () => {
  const queries = { todo: ["release", "open", "Order"], dashboard: ["event", "1,2"], nav: ["sign", "dashboard"], article: ["WebAssembly", "browser"], synthetic: ["todo", "invoice"] };
  for (const name of NAMES) {
    test(`${name}: search and diff`, async () => {
      const bytes = bytesOf(name);
      const f = files[name];
      for (const q of [...queries[name], "zz-no-such-text"]) {
        assert.deepEqual(await core.search(bytes, q), ok("inspect", f, "--search", q), `search ${q}`);
      }
      const dur = (await core.inspect(bytes)).duration_ms;
      for (const [from, to] of [[0, dur], [Math.floor(dur / 3), Math.floor((2 * dur) / 3)], [dur, dur]]) {
        assert.deepEqual(
          await core.diff(bytes, { from, to }),
          ok("inspect", f, "--diff", `${from}ms..${to}ms`),
          `diff ${from}..${to}`,
        );
      }
      const reversed = run("inspect", f, "--diff", `${dur}ms..0ms`);
      await assert.rejects(core.diff(bytes, { from: dur, to: 0 }), (e) => e.code === reversed.json.error.code);
    });
  }
});

describe("patch / PII", () => {
  const rules = {
    ops: [
      { op: "redact", selector: "h1, .user-email, nav a", placeholder: "••••" },
      { op: "replace", match: "re:/\\b(todo|event|webassembly)\\b/i", with: "Thing" },
      { op: "set", selector: "li, a", attr: "data-reviewed", value: "yes" },
      { op: "remove", selector: "script, img" },
      { op: "replace", match: "Order", with: "Parcel", range: [0, 1500] },
    ],
  };
  for (const name of NAMES) {
    test(`${name}: patch rules, dry run, redactPii, verifyNoPii`, async () => {
      const bytes = bytesOf(name);
      const f = files[name];
      const spec = tmp("rules.json");
      writeFileSync(spec, JSON.stringify(rules));

      const out = tmp("patched.dcast");
      const c = ok("patch", f, "--spec", spec, "-o", out);
      const w = await core.patch(bytes, rules);
      sameBytes(w.bytes, readFileSync(out), "patch");
      assert.deepEqual(w.report, c.report);
      assert.ok(w.report.total_matches > 0, "rules match something in every fixture");
      assert.ok(!Buffer.from(w.bytes).equals(bytes), "patch changed the archive");

      const dry = ok("patch", f, "--spec", spec, "--dry-run");
      const wDry = await core.patch(bytes, rules.ops, { dryRun: true });
      assert.deepEqual(wDry.report, dry.report);
      assert.equal(wDry.bytes.length, 0);

      const piiSpec = tmp("pii.json");
      writeFileSync(piiSpec, JSON.stringify({ ops: [{ op: "redact", match: "preset:pii" }] }));
      const redactedPath = tmp("redacted.dcast");
      const cr = ok("patch", f, "--spec", piiSpec, "-o", redactedPath);
      const wr = await core.redactPii(bytes);
      sameBytes(wr.bytes, readFileSync(redactedPath), "redactPii");
      assert.deepEqual(wr.report, cr.report);

      // verifyNoPii agrees with the CLI's --verify-no-pii gate (exit 6 when findings remain).
      const noop = tmp("noop.json");
      writeFileSync(noop, JSON.stringify({ ops: [] }));
      for (const [path, data] of [[f, bytes], [redactedPath, wr.bytes]]) {
        const gate = run("patch", path, "--spec", noop, "--verify-no-pii", "--dry-run");
        const v = await core.verifyNoPii(data);
        assert.equal(v.ok, gate.code === 0, `gate exit ${gate.code} vs ${v.findings.length} findings`);
        if (!v.ok) assert.equal(gate.code, 6);
        assert.equal(v.ok, v.findings.length === 0);
      }
      assert.equal((await core.verifyNoPii(wr.bytes)).ok, true, "redactPii leaves no findings");
    });
  }

  // `mirror.dcast`: a page that copies what is typed into it, by replacing a text node on every
  // key and in other ways. No start of the address may be left, and verifyNoPii has to see one
  // that is (the mirror as builds before 1.0 left it: only the whole value redacted).
  test("mirror: no keystroke is left, and verifyNoPii sees one that is", async () => {
    const bytes = readFileSync(join(fixtures, "mirror.dcast"));
    const mails = ["jane.doe@example.com", "mary.major@example.org"];
    const starts = (doc) => {
      const out = [];
      JSON.stringify(doc.events, (_, v) => {
        if (typeof v === "string" && v && mails.some((m) => m.startsWith(v) || v.includes(m.slice(0, 4)))) out.push(v);
        return v;
      });
      return out;
    };
    assert.ok(starts((await core.decode(bytes)).doc).length > 40, "the fixture has the keystrokes");
    const w = await core.redactPii(bytes);
    assert.deepEqual(starts((await core.decode(w.bytes)).doc), []);
    assert.equal((await core.verifyNoPii(w.bytes)).ok, true);

    const file = tmp("mirror.dcast");
    writeFileSync(file, bytes);
    const out = tmp("mirror-red.dcast");
    ok("patch", file, "--replace", "preset:pii=[REDACTED]", "--verify-no-pii", "-o", out);
    sameBytes(w.bytes, readFileSync(out), "redactPii");

    const half = await core.decode(bytes);
    half.doc = JSON.parse(JSON.stringify(half.doc).replace(/[\w.+-]+(@|%40)[\w-]+\.[\w.]+/g, "[REDACTED]"));
    const v = await core.verifyNoPii(await core.encode(half.doc, half.assets));
    assert.equal(v.ok, false);
    assert.deepEqual([...new Set(v.findings.map((f) => f.kind))], ["partial"]);
  });

  test("synthetic fixture really contains PII of every kind", async () => {
    const kinds = new Set((await core.verifyNoPii(bytesOf("synthetic"))).findings.map((x) => x.kind));
    for (const k of ["api_key", "credit_card", "email"]) assert.ok(kinds.has(k), `missing ${k}`);
  });
});

describe("edit / concat / verify / opt", () => {
  for (const name of NAMES) {
    test(`${name}: trim, cut, speed, compressIdle, combined edit`, async () => {
      const bytes = bytesOf(name);
      const f = files[name];
      const d = (await core.inspect(bytes)).duration_ms;
      const a = Math.floor(d / 4);
      const b = Math.floor((3 * d) / 4);
      const cases = [
        [(x) => core.trim(x, { start: a, end: b }), ["--trim", `${a}ms..${b}ms`]],
        [(x) => core.cut(x, { start: a, end: b }), ["--cut", `${a}ms..${b}ms`]],
        [(x) => core.cut(x, [{ start: 0, end: a }, { start: b, end: d }]), ["--cut", `0ms..${a}ms`, "--cut", `${b}ms..${d}ms`]],
        [(x) => core.speed(x, 2.5), ["--speed", "2.5x"]],
        [(x) => core.speed(x, { start: a, end: b, factor: 3 }), ["--speed", `${a}ms..${b}ms=3x`]],
        [(x) => core.compressIdle(x, { threshold: 300 }), ["--compress-idle", "300ms"]],
        [
          (x) => core.edit(x, { trim: [0, b], cuts: [[a, a + 50]], speed: 1.5, compressIdle: 250 }),
          ["--trim", `0ms..${b}ms`, "--cut", `${a}ms..${a + 50}ms`, "--speed", "1.5x", "--compress-idle", "250ms"],
        ],
      ];
      for (const [fn, args] of cases) {
        const out = tmp("edited.dcast");
        const c = ok("edit", f, ...args, "-o", out);
        const w = await fn(bytes);
        sameBytes(w.bytes, readFileSync(out), `edit ${args.join(" ")}`);
        assert.equal(w.report.duration_ms, c.duration_ms);
      }
      const reversed = run("edit", f, "--trim", `${b}ms..${a}ms`, "-o", tmp("x.dcast"));
      await assert.rejects(core.trim(bytes, { start: b, end: a }), (e) => e.code === reversed.json.error.code);
    });

    test(`${name}: verify`, async () => {
      const { browser, ...c } = ok("verify", files[name]);
      assert.equal(browser, null);
      assert.deepEqual(await core.verify(bytesOf(name)), c);
    });
  }

  test("verify reports violations identically on a broken archive", async () => {
    const { doc, assets } = await core.decode(bytesOf("dashboard"));
    doc.events.reverse(); // out-of-order timestamps, first event not a keyframe
    const broken = await core.encode(doc, assets, { flags: 0 }); // also unsanitized
    const path = tmp("broken.dcast");
    writeFileSync(path, broken);
    const r = spawnSync(cli, ["--json", "--config", emptyConfig, "verify", path], { encoding: "utf8" });
    assert.equal(r.status, 6);
    const w = await core.verify(broken);
    assert.equal(w.ok, false);
    assert.ok(w.violations.length > 0);
    // The CLI prints one JSON document: the failure envelope carrying the report; compare the report.
    const { browser, error, ...c } = JSON.parse(r.stdout);
    assert.equal(error.code, "VERIFY_FAILED");
    assert.equal(browser, null);
    assert.deepEqual(w, c);
  });

  test("concat", async () => {
    const combos = [["todo", "dashboard"], ["nav", "synthetic", "todo"], ["article", "todo"]];
    for (const combo of combos) {
      const out = tmp("concat.dcast");
      const c = ok("concat", ...combo.map((n) => files[n]), "-o", out);
      const w = await core.concat(combo.map(bytesOf));
      sameBytes(w.bytes, readFileSync(out), `concat ${combo}`);
      assert.deepEqual(w.report, { inputs: c.inputs, duration_ms: c.duration_ms, pages: c.pages });
    }
  });

  test("opt (separate module)", async (t) => {
    const names = [...NAMES];
    if (existsSync(SYSTEM_FONT)) {
      files.font = tmp("font.dcast");
      writeFileSync(files.font, await withFont(SYSTEM_FONT));
      names.push("font");
    } else {
      t.diagnostic(`${SYSTEM_FONT} not found; font subsetting parity not exercised`);
    }
    const stats = {};
    for (const name of names) {
      const f = files[name];
      for (const [opts, args] of [
        [{}, []],
        [{ webp: false, subsetFonts: false, keyframeEvery: 1000, stripProvenance: true }, ["--no-webp", "--no-fonts", "--keyframe-every", "1000ms", "--strip-provenance"]],
      ]) {
        const out = tmp("opt.dcast");
        const c = ok("opt", f, ...args, "-o", out);
        const w = await opt(bytesOf(name), opts);
        sameBytes(w.bytes, readFileSync(out), `opt ${name} ${args.join(" ")}`);
        assert.deepEqual(w.report, c.stats);
        if (args.length === 0) stats[name] = w.report;
      }
    }
    assert.ok(stats.article.webp_converted > 0, "article images are transcoded to WebP");
    if (stats.font) assert.equal(stats.font.fonts_subsetted, 1, "the web font is subset");
  });
});
