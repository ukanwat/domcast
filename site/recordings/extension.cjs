// The picture of the Chrome extension on the landing page: its real popup (packages/extension),
// with the extension APIs answered here, showing the demo app as the active tab.
// node extension.cjs <out.png>
const path = require("node:path");
const fs = require("node:fs");
const root = path.join(__dirname, "../../packages");
const from = (p) => ({ paths: [path.join(root, p)] });
const { chromium } = require(require.resolve("playwright", from("playwright")));
const esbuild = require(require.resolve("esbuild", from("playwright")));
(async () => {
  const dir = path.join(root, "extension");
  const js = esbuild.buildSync({ entryPoints: [path.join(dir, "src/popup.ts")], bundle: true, write: false, format: "esm" }).outputFiles[0].text;
  const b = await chromium.launch({ channel: "chrome", args: ["--mute-audio", ...(process.env.CHROME_NO_SANDBOX ? ["--no-sandbox"] : [])] });
  const page = await b.newPage({ viewport: { width: 320, height: 250 }, deviceScaleFactor: 2, colorScheme: "dark" });
  await page.route("http://popup.test/**", (r) => {
    const f = new URL(r.request().url()).pathname.slice(1);
    if (f === "popup.js") return r.fulfill({ contentType: "text/javascript", body: js });
    return r.fulfill({ contentType: f.endsWith(".css") ? "text/css" : "text/html", body: fs.readFileSync(path.join(dir, "public", f)) });
  });
  await page.addInitScript(() => {
    window.chrome = {
      tabs: { query: async () => [{ id: 1, title: "Skarhaven: Slackwater", url: "https://slackwater.example/app/" }] },
      runtime: { sendMessage: async () => ({ ok: true, value: { state: "idle" } }) },
    };
  });
  await page.goto("http://popup.test/popup.html");
  await page.getByText("Skarhaven").waitFor();
  await page.screenshot({ path: process.argv[2] });
  await b.close();
})().catch((e) => { console.error(e); process.exit(1); });
