import { build } from "esbuild";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const root = dirname(fileURLToPath(import.meta.url));
const distDir = join(root, "dist");
const iconsDir = join(distDir, "icons");

const playerEntry = resolve(root, "../player/src/index.ts");
const playerStandaloneEntry = resolve(root, "../player/src/standalone.ts");
const playerBuiltBundle = resolve(root, "../player/dist/player.min.js");

const captureEntry = resolve(root, "../capture/src/index.ts");
const captureIifeEntry = resolve(root, "../capture/src/iife.ts");
const captureBuiltBundle = resolve(root, "../capture/dist/capture-hook.iife.js");

// Minimal CRC32 + PNG encoder for crisp zero-dependency extension icons
const CRC_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) {
    c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  }
  CRC_TABLE[i] = c >>> 0;
}

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crcBuf]);
}

function signedRoundedRectDist(x, y, cx, cy, hw, hh, r) {
  const qx = Math.abs(x - cx) - hw + r;
  const qy = Math.abs(y - cy) - hh + r;
  const out = Math.hypot(Math.max(qx, 0), Math.max(qy, 0));
  const inside = Math.min(Math.max(qx, qy), 0);
  return out + inside - r;
}

function signedSegmentDist(px, py, ax, ay, bx, by) {
  const pax = px - ax;
  const pay = py - ay;
  const bax = bx - ax;
  const bay = by - ay;
  const h = Math.max(0, Math.min(1, (pax * bax + pay * bay) / (bax * bax + bay * bay)));
  return Math.hypot(pax - bax * h, pay - bay * h);
}

function clamp01(v) {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

function blendPixel(dst, idx, r, g, b, a) {
  const sa = clamp01(a);
  if (sa <= 0) return;
  const da = dst[idx + 3] / 255;
  const outA = sa + da * (1 - sa);
  if (outA <= 0) return;
  dst[idx] = Math.round((r * sa + dst[idx] * da * (1 - sa)) / outA);
  dst[idx + 1] = Math.round((g * sa + dst[idx + 1] * da * (1 - sa)) / outA);
  dst[idx + 2] = Math.round((b * sa + dst[idx + 2] * da * (1 - sa)) / outA);
  dst[idx + 3] = Math.round(outA * 255);
}

function renderIconPng(size) {
  const rgba = new Uint8Array(size * size * 4);
  const aa = Math.max(0.8, size / 64);

  for (let py = 0; py < size; py++) {
    for (let px = 0; px < size; px++) {
      // Sample in 128x128 icon design space
      const x = ((px + 0.5) / size) * 128;
      const y = ((py + 0.5) / size) * 128;
      const idx = (py * size + px) * 4;

      // Dark rounded square background
      const bgD = signedRoundedRectDist(x, y, 64, 64, 60, 60, 26);
      const bgCov = clamp01(0.5 - bgD / (aa * 1.4));
      blendPixel(rgba, idx, 15, 17, 23, bgCov);

      // Subtle inner border ring
      const borderD = Math.abs(signedRoundedRectDist(x, y, 64, 64, 52, 52, 20)) - 2.2;
      const borderCov = clamp01(0.5 - borderD / (aa * 1.4));
      blendPixel(rgba, idx, 45, 51, 68, borderCov * bgCov);

      // White geometric "D" glyph outline
      const strokeHalf = size <= 16 ? 7.2 : 5.6;
      const spine = signedSegmentDist(x, y, 40, 36, 40, 92) - strokeHalf;
      const topBar = signedSegmentDist(x, y, 40, 36, 66, 36) - strokeHalf;
      const botBar = signedSegmentDist(x, y, 40, 92, 66, 92) - strokeHalf;
      // Right semicircle centered at (66, 64), radius 28
      let arcD = 999;
      if (x >= 66) {
        arcD = Math.abs(Math.hypot(x - 66, y - 64) - 28) - strokeHalf;
      } else {
        arcD = Math.min(
          Math.hypot(x - 66, y - 36) - strokeHalf,
          Math.hypot(x - 66, y - 92) - strokeHalf,
        );
      }
      const dDist = Math.min(spine, topBar, botBar, arcD);
      const dCov = clamp01(0.5 - dDist / (aa * 1.5));
      blendPixel(rgba, idx, 243, 245, 248, dCov);

      // Crimson record dot centered at (64, 64)
      const dotR = size <= 16 ? 13 : 11.5;
      const dotD = Math.hypot(x - 64, y - 64) - dotR;
      const dotCov = clamp01(0.5 - dotD / (aa * 1.5));
      blendPixel(rgba, idx, 239, 68, 68, dotCov);
    }
  }

  // Raw PNG scanlines with filter byte 0
  const stride = size * 4;
  const raw = Buffer.alloc((stride + 1) * size);
  for (let y = 0; y < size; y++) {
    raw[y * (stride + 1)] = 0;
    raw.set(rgba.subarray(y * stride, (y + 1) * stride), y * (stride + 1) + 1);
  }

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0; // compression
  ihdr[11] = 0; // filter
  ihdr[12] = 0; // interlace

  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([
    signature,
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", deflateSync(raw, { level: 9 })),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

rmSync(distDir, { recursive: true, force: true });
mkdirSync(iconsDir, { recursive: true });

// 1. Copy static public files (manifest.json, HTML, CSS)
cpSync(join(root, "public"), distDir, { recursive: true });

// 2. Generate crisp PNG icons (16, 32, 48, 128) + copy SVG
for (const size of [16, 32, 48, 128]) {
  writeFileSync(join(iconsDir, `icon-${size}.png`), renderIconPng(size));
}
copyFileSync(join(root, "icons/icon.svg"), join(iconsDir, "icon.svg"));

// 3. Bundle extension entry points with esbuild
const alias = {
  "@domcast/player": playerEntry,
  "@domcast/capture": captureEntry,
};

const shared = {
  bundle: true,
  minify: true,
  target: ["es2022"],
  platform: "browser",
  legalComments: "none",
  alias,
};

await Promise.all([
  build({
    ...shared,
    entryPoints: [join(root, "src/background.ts")],
    outfile: join(distDir, "background.js"),
    format: "esm",
  }),
  build({
    ...shared,
    entryPoints: [join(root, "src/content.ts")],
    outfile: join(distDir, "content.js"),
    format: "iife",
  }),
  build({
    ...shared,
    entryPoints: [join(root, "src/page-bridge.ts")],
    outfile: join(distDir, "page-bridge.js"),
    format: "iife",
  }),
  build({
    ...shared,
    entryPoints: [join(root, "src/popup.ts")],
    outfile: join(distDir, "popup.js"),
    format: "esm",
  }),
  build({
    ...shared,
    entryPoints: [join(root, "src/offscreen.ts")],
    outfile: join(distDir, "offscreen.js"),
    format: "esm",
  }),
  build({
    ...shared,
    entryPoints: [join(root, "src/studio.ts")],
    outfile: join(distDir, "studio.js"),
    format: "esm",
  }),
]);

// 4. Include capture-hook.iife.js (copy if prebuilt, else bundle from source without touching ../capture)
if (existsSync(captureBuiltBundle)) {
  copyFileSync(captureBuiltBundle, join(distDir, "capture-hook.iife.js"));
} else {
  await build({
    bundle: true,
    minify: true,
    target: ["es2022"],
    platform: "browser",
    legalComments: "none",
    entryPoints: [captureIifeEntry],
    outfile: join(distDir, "capture-hook.iife.js"),
    format: "iife",
    globalName: "__domcastCapture",
    footer: {
      js: "if(typeof window!=='undefined'){window.__domcastCapture=__domcastCapture;}",
    },
  });
}

// 5. Include player.min.js (copy if prebuilt, else bundle from source without touching ../player)
if (existsSync(playerBuiltBundle)) {
  copyFileSync(playerBuiltBundle, join(distDir, "player.min.js"));
} else {
  await build({
    bundle: true,
    minify: true,
    target: ["es2022"],
    platform: "browser",
    legalComments: "none",
    entryPoints: [playerStandaloneEntry],
    outfile: join(distDir, "player.min.js"),
    format: "iife",
    globalName: "__domcast__",
  });
}

// 6. The player's lazily loaded tiles/media module, next to the player and studio scripts.
const mediaBuiltBundle = resolve(root, "../player/dist/media.min.js");
if (existsSync(mediaBuiltBundle)) {
  copyFileSync(mediaBuiltBundle, join(distDir, "media.min.js"));
} else {
  await build({
    bundle: true,
    minify: true,
    target: ["es2022"],
    platform: "browser",
    legalComments: "none",
    entryPoints: [resolve(root, "../player/src/media.ts")],
    outfile: join(distDir, "media.min.js"),
    format: "iife",
  });
}

console.log("\nBuilt @domcast/extension -> dist/");
const files = [
  "manifest.json",
  "background.js",
  "content.js",
  "page-bridge.js",
  "capture-hook.iife.js",
  "player.min.js",
  "media.min.js",
  "popup.html",
  "popup.css",
  "popup.js",
  "offscreen.html",
  "offscreen.js",
  "studio.html",
  "studio.css",
  "studio.js",
  "icons/icon-16.png",
  "icons/icon-32.png",
  "icons/icon-48.png",
  "icons/icon-128.png",
];
for (const f of files) {
  const bytes = statSync(join(distDir, f)).size;
  console.log(`  ${f.padEnd(22)} ${String(bytes).padStart(7)} B`);
}
