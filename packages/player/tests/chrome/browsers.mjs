// The browsers a test runs in, side by side: Chrome and Playwright's Firefox and WebKit.
// CI=1 (or DOMCAST_ENGINES_REQUIRED=1): a missing engine or Playwright fails, never SKIPs.
// ENGINES=chromium,webkit: only those.
import { createRequire } from "node:module";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const CHROME = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const REQUIRED = !!(process.env.CI || process.env.DOMCAST_ENGINES_REQUIRED);
const env = { ...process.env };
for (const s of ["CONTENT", "GMP", "RDD", "SOCKET_PROCESS", "UTILITY"]) env[`MOZ_DISABLE_${s}_SANDBOX`] = "1";

/** Runs `check(engine, browser)` in each; it returns whether it passed. */
export async function inEachBrowser(test, check) {
  const missing = (what) => {
    console.log(`${REQUIRED ? "FAIL" : "SKIP"} ${test}: ${what}`);
    if (REQUIRED) process.exitCode = 1;
  };
  let pw;
  try {
    pw = createRequire(path.join(here, "../../../playwright/package.json"))("playwright");
  } catch {
    return missing("playwright not installed");
  }
  const only = process.env.ENGINES?.split(",");
  await Promise.all(["chromium", "firefox", "webkit"].filter((n) => !only || only.includes(n)).map(async (name) => {
    let b;
    try {
      b = name === "chromium"
        ? await pw.chromium.launch({ executablePath: CHROME, args: ["--mute-audio", ...(process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [])] })
        : await pw[name].launch({ env, ...(name === "firefox" && { firefoxUserPrefs: { "media.volume_scale": "0.0" } }) });
    } catch (e) {
      return missing(`${name}: ${String(e.message).split("\n")[0]}`);
    }
    let ok = false;
    try {
      ok = await check(name, b);
    } catch (e) {
      console.error(`FAIL ${test} ${name}: ${e.stack}`);
    } finally {
      await b.close();
    }
    if (!ok) process.exitCode = 1;
    console.log(`${ok ? "PASS" : "FAIL"} ${test} ${name}`);
  }));
}

/** Prints each key of `want` that `got` differs in; true if none does. */
export function same(what, got, want) {
  const bad = Object.keys(want).filter((k) => JSON.stringify(got[k]) !== JSON.stringify(want[k]));
  for (const k of bad) console.error(`FAIL ${what} ${k}: got ${JSON.stringify(got[k])} want ${JSON.stringify(want[k])}`);
  return !bad.length;
}
