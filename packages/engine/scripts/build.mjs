// Builds dist/engine.js + dist/engine_bg.wasm from crates/domcast-cdp-wasm (the domcast-cdp
// recording engine). Same toolchain as @domcast/core: a rustup toolchain with
// wasm32-unknown-unknown (RUSTUP_HOME/CARGO_HOME honoured), wasm-bindgen-cli at the version
// pinned in the crate, and optionally wasm-opt. Override tool paths with WASM_BINDGEN / WASM_OPT.

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, gzipSync, constants as zlib } from "node:zlib";

const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repo = resolve(pkgDir, "../..");
const dist = join(pkgDir, "dist");
const targetDir = join(repo, "target", "wasm");
const target = "wasm32-unknown-unknown";
const cargoHome = process.env.CARGO_HOME || join(homedir(), ".cargo");
const crateToml = join(repo, "crates/domcast-cdp-wasm/Cargo.toml");

function run(cmd, args, opts = {}) {
  return execFileSync(cmd, args, { stdio: ["ignore", "pipe", "inherit"], encoding: "utf8", ...opts });
}

function findTool(envVar, name) {
  if (process.env[envVar]) return process.env[envVar];
  for (const dir of (process.env.PATH || "").split(":").concat(join(cargoHome, "bin"))) {
    const p = join(dir, name);
    if (dir && existsSync(p)) return p;
  }
  return null;
}

function fail(msg) {
  console.error(`@domcast/engine build: ${msg}`);
  process.exit(1);
}

const libdir = (() => {
  try {
    return run("rustc", ["--print", "target-libdir", "--target", target]).trim();
  } catch {
    return "";
  }
})();
if (!libdir || !existsSync(libdir)) {
  fail(
    `rustc on PATH has no ${target} standard library. Use a rustup toolchain and run ` +
      `\`rustup target add ${target}\` (set RUSTUP_HOME/CARGO_HOME if it isn't your default).`,
  );
}
const pinned = /wasm-bindgen\s*=\s*"=([\d.]+)"/.exec(readFileSync(crateToml, "utf8"))?.[1];
const bindgen = findTool("WASM_BINDGEN", "wasm-bindgen");
const bindgenVersion = bindgen ? run(bindgen, ["--version"]).trim().split(/\s+/)[1] : null;
if (bindgenVersion !== pinned) {
  fail(
    `wasm-bindgen ${pinned} is required (found ${bindgenVersion ?? "none"}). ` +
      `Install it with \`cargo install wasm-bindgen-cli --version ${pinned} --locked\`.`,
  );
}
const wasmOpt = findTool("WASM_OPT", "wasm-opt");
if (!wasmOpt) console.warn("@domcast/engine build: wasm-opt not found; shipping un-optimised wasm");

rmSync(dist, { recursive: true, force: true });
mkdirSync(dist, { recursive: true });
// The wasm contains third-party crates: the published package carries their licences.
copyFileSync(join(repo, "THIRD_PARTY_NOTICES.md"), join(pkgDir, "THIRD_PARTY_NOTICES.md"));
// Keep build-machine paths out of the shipped binary.
const rustflags = [
  process.env.RUSTFLAGS || "",
  `--remap-path-prefix=${repo}=/domcast`,
  `--remap-path-prefix=${cargoHome}=/cargo`,
].join(" ").trim();
run(
  "cargo",
  ["build", "-p", "domcast-cdp-wasm", "--lib", "--target", target, "--target-dir", targetDir, "--profile", "wasm"],
  { cwd: repo, env: { ...process.env, RUSTFLAGS: rustflags }, stdio: ["ignore", "inherit", "inherit"] },
);
const staged = join(targetDir, "domcast_engine.wasm");
copyFileSync(join(targetDir, target, "wasm", "domcast_cdp_wasm.wasm"), staged);
run(bindgen, ["--target", "web", "--no-typescript", "--out-dir", dist, "--out-name", "engine", staged]);
const wasm = join(dist, "engine_bg.wasm");
if (wasmOpt) {
  run(wasmOpt, [
    "-Oz", "--strip-debug", "--strip-producers",
    "--enable-bulk-memory", "--enable-mutable-globals", "--enable-nontrapping-float-to-int",
    "--enable-sign-ext", "--enable-reference-types", "--enable-multivalue",
    wasm, "-o", wasm,
  ]);
}
const bytes = readFileSync(wasm);
const size = {
  raw: bytes.length,
  gzip: gzipSync(bytes, { level: 9 }).length,
  brotli: brotliCompressSync(bytes, { params: { [zlib.BROTLI_PARAM_QUALITY]: 11 } }).length,
};
writeFileSync(join(dist, "size.json"), JSON.stringify(size, null, 2) + "\n");
const kb = (n) => `${(n / 1024).toFixed(1)} KB`;
console.log(`@domcast/engine: ${kb(size.raw)} raw, ${kb(size.gzip)} gzip, ${kb(size.brotli)} brotli`);
