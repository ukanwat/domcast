// Builds the two WebAssembly modules of @domcast/core from crates/domcast-wasm:
//   dist/core.js + dist/core_bg.wasm  (feature "core": everything except optimisation)
//   dist/opt.js  + dist/opt_bg.wasm   (feature "opt": font subsetting + WebP)
//
// Needs: a rustup toolchain with the wasm32-unknown-unknown target (cargo/rustc on PATH;
// RUSTUP_HOME/CARGO_HOME are honoured), wasm-bindgen-cli at the exact version pinned in
// crates/domcast-wasm/Cargo.toml, and optionally wasm-opt (binaryen) for -Oz.
// Override tool paths with WASM_BINDGEN / WASM_OPT.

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
const MODULES = ["core", "opt"];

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
  console.error(`@domcast/core build: ${msg}`);
  process.exit(1);
}

// 1. Toolchain checks.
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
const pinned = /wasm-bindgen\s*=\s*"=([\d.]+)"/.exec(
  readFileSync(join(repo, "crates/domcast-wasm/Cargo.toml"), "utf8"),
)?.[1];
const bindgen = findTool("WASM_BINDGEN", "wasm-bindgen");
const bindgenVersion = bindgen ? run(bindgen, ["--version"]).trim().split(/\s+/)[1] : null;
if (bindgenVersion !== pinned) {
  fail(
    `wasm-bindgen ${pinned} is required (found ${bindgenVersion ?? "none"}). ` +
      `Install it with \`cargo install wasm-bindgen-cli --version ${pinned} --locked\`.`,
  );
}
const wasmOpt = findTool("WASM_OPT", "wasm-opt");
if (!wasmOpt) console.warn("@domcast/core build: wasm-opt not found; shipping un-optimised wasm");

// 2. Build each module: cargo -> wasm-bindgen (web target) -> wasm-opt -Oz.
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
const sizes = {};
for (const mod of MODULES) {
  run(
    "cargo",
    [
      "build", "-p", "domcast-wasm", "--lib",
      "--target", target, "--target-dir", targetDir, "--profile", "wasm",
      "--no-default-features", "--features", mod,
    ],
    { cwd: repo, env: { ...process.env, RUSTFLAGS: rustflags }, stdio: ["ignore", "inherit", "inherit"] },
  );
  const raw = join(targetDir, target, "wasm", `domcast_wasm.wasm`);
  const staged = join(targetDir, `domcast_${mod}.wasm`);
  copyFileSync(raw, staged);
  run(bindgen, ["--target", "web", "--no-typescript", "--out-dir", dist, "--out-name", mod, staged]);
  const wasm = join(dist, `${mod}_bg.wasm`);
  if (wasmOpt) {
    // The feature set rustc enables by default for wasm32 (all baseline in current browsers/Node).
    run(wasmOpt, [
      "-Oz", "--strip-debug", "--strip-producers",
      "--enable-bulk-memory", "--enable-mutable-globals", "--enable-nontrapping-float-to-int",
      "--enable-sign-ext", "--enable-reference-types", "--enable-multivalue",
      wasm, "-o", wasm,
    ]);
  }
  const bytes = readFileSync(wasm);
  sizes[mod] = {
    raw: bytes.length,
    gzip: gzipSync(bytes, { level: 9 }).length,
    brotli: brotliCompressSync(bytes, { params: { [zlib.BROTLI_PARAM_QUALITY]: 11 } }).length,
  };
}

writeFileSync(join(dist, "size.json"), JSON.stringify(sizes, null, 2) + "\n");
for (const [mod, s] of Object.entries(sizes)) {
  const kb = (n) => `${(n / 1024).toFixed(1)} KB`;
  console.log(`@domcast/core ${mod}: ${kb(s.raw)} raw, ${kb(s.gzip)} gzip, ${kb(s.brotli)} brotli`);
}
