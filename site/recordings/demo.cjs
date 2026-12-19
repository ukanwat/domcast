// The product-demo recording on the landing page: a guided walkthrough of resend.com/pricing,
// recorded the agent-native way (start → mark each step → stop). Each mark's label is the step's
// tooltip on the page, and the click right after it is the step's hotspot.
// node demo.cjs <cdp-port> <out.dcast>  (DOMCAST = the CLI binary)
const path = require("node:path");
const { chromium } = require(require.resolve("playwright", { paths: [path.join(__dirname, "../../packages/playwright")] }));
const { execFileSync } = require("node:child_process");
const B = process.env.DOMCAST;
const [port, out] = process.argv.slice(2);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const dc = (...a) => execFileSync(B, a, { env: { ...process.env, CHROME_NO_SANDBOX: "1" } }).toString();
async function moveClick(page, x, y) {
  await page.mouse.move(x, y, { steps: 22 });
  await wait(250);
  await page.mouse.down(); await page.mouse.up();
}
(async () => {
  const br = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  const page = br.contexts()[0].pages()[0];
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("https://resend.com/pricing", { waitUntil: "networkidle" });
  await wait(1200);
  await page.mouse.move(640, 220);
  dc("start", "--cdp", port, "--session", "demo", "--viewport", "1280x800", "--json", "-f");
  await wait(1200);
  const tab = await page.getByRole("tab", { name: "Marketing emails" }).boundingBox();
  dc("mark", "marketing", "--label", "Pick what you send: marketing emails", "--selector", "button[role=tab]:nth-of-type(2)", "--session", "demo");
  await moveClick(page, tab.x + tab.width / 2, tab.y + tab.height / 2);
  await wait(1800);
  const track = await page.locator("input[type=range]").first().boundingBox();
  dc("mark", "volume", "--label", "Slide to your monthly volume", "--session", "demo");
  // the slider spans 3,000 … 3,000,000+ in 8 steps; click the 4th stop (200,000)
  await moveClick(page, track.x + track.width * (3 / 8), track.y + track.height / 2);
  await wait(1800);
  const t2 = await page.getByRole("tab", { name: "Transactional emails" }).boundingBox();
  dc("mark", "compare", "--label", "Compare with transactional emails", "--session", "demo");
  await moveClick(page, t2.x + t2.width / 2, t2.y + t2.height / 2);
  await wait(1800);
  dc("mark", "plan", "--label", "Pick the plan that fits", "--session", "demo");
  const pro = await page.getByText("$20 / mo", { exact: false }).first().boundingBox().catch(() => null);
  if (pro) await moveClick(page, pro.x + pro.width / 2, pro.y + pro.height / 2);
  else await moveClick(page, 485, 610);
  await wait(2000);
  dc("stop", "--session", "demo", "-o", out, "--opt", "--json", "-f");
  await br.close();
})().catch((e) => { console.error(e); process.exit(1); });
