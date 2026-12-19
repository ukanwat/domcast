// REVIEW-W25 M8: a 408 KB .dcast whose JSON inflates to 400 MB (the reviewer's bomb.dcast, shared
// with the Rust decoder's test) fails cleanly with INVALID_DCAST instead of inflating, and so does
// the same bomb with a gzip trailer that lies about its size (the stream stops at the claim).
import fs from "node:fs";
import path from "node:path";
import { expect, run } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const file = fs.readFileSync(path.join(here, "../../../../crates/domcast-format/tests/fixtures/bomb.dcast"));
const t = Date.now();
const { result } = await run({ file, body: `r.loaded=true;` });
const ms = Date.now() - t;
expect("gzip-bomb", { error: result.error?.split(":")[0], loaded: result.loaded ?? false, fast: ms < 10000 }, { error: "INVALID_DCAST", loaded: false, fast: true });
console.log(`  (${ms} ms including Chrome start; ${result.error ?? "loaded"})`);

const lying = Buffer.from(file);
lying.writeUInt32LE(1000, 16 + lying.readUInt32LE(8) - 4);
const { result: r2 } = await run({ file: lying, body: `r.loaded=true;` });
expect("gzip-bomb lying trailer", { error: r2.error, loaded: r2.loaded ?? false }, { error: "INVALID_DCAST: JSON size != declared 1000 B", loaded: false });
