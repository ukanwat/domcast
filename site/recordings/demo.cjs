// The product-demo recording on the landing page: a guided walkthrough of the demo app's pricing,
// recorded the agent-native way (start → mark each step → stop). Each mark's label is the step's
// tooltip on the page, and the click right after it is the step's hotspot.
// node demo.cjs <cdp-port> <out.dcast>  (DOMCAST = the CLI binary, APP = the demo app's address)
const path = require("node:path");
const { chromium } = require(require.resolve("playwright", { paths: [path.join(__dirname, "../../packages/playwright")] }));
const { execFileSync } = require("node:child_process");
const B = process.env.DOMCAST;
const [port, out] = process.argv.slice(2);
const { wait, click, clickAt: moveClick, moveTo } = require("./pointer.cjs");
const dc = (...a) => execFileSync(B, a, { env: { ...process.env, CHROME_NO_SANDBOX: "1" } }).toString();
(async () => {
  const br = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  const page = br.contexts()[0].pages()[0];
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${process.env.APP}/pricing/`, { waitUntil: "networkidle" });
  await wait(800);
  await moveTo(page, 640, 220);
  dc("start", "--cdp", port, "--session", "demo", "--viewport", "1280x800", "--json", "-f");
  await wait(1200);
  dc("mark", "billing", "--label", "Pay monthly or yearly", "--selector", "[data-v=month]", "--session", "demo");
  await click(page, page.locator("[data-v=month]"));
  await wait(1800);
  const track = await page.locator("#berths").boundingBox();
  dc("mark", "berths", "--label", "Slide to the length of your quay", "--session", "demo");
  // seven stops; the thumb's centre runs from 15 px inside one end to 15 px inside the other
  await moveClick(page, track.x + 15 + (track.width - 30) * (5 / 6), track.y + track.height / 2);
  await wait(1800);
  dc("mark", "plan", "--label", "Pick the plan that fits", "--session", "demo");
  await click(page, page.locator("[data-plan=port] h2"));
  await wait(2000);
  dc("stop", "--session", "demo", "-o", out, "--opt", "--json", "-f");
  await br.close();
})().catch((e) => { console.error(e); process.exit(1); });
