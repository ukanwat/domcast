// Drives the tab that `domcast rec ... -- node drive.cjs <scene>` opened, over the
// CDP endpoint domcast exports as DOMCAST_CDP_URL. Used to make the site's recordings.
const path = require("node:path");
const { chromium } = require(require.resolve("playwright", { paths: [path.join(__dirname, "../../packages/playwright")] }));

const scene = process.argv[2];
const sceneName = scene;
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

async function moveTo(page, locator) {
  const box = await locator.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 18 });
  await wait(150);
}

async function click(page, locator) {
  await moveTo(page, locator);
  await page.mouse.down();
  await page.mouse.up();
}

async function scroll(page, dy, steps = 8) {
  for (let i = 0; i < steps; i++) {
    await page.mouse.wheel(0, dy / steps);
    await wait(60);
  }
}

const scenes = {
  async todo(page) {
    await wait(800);
    await click(page, page.locator("#new"));
    await page.keyboard.type("Ship the player", { delay: 70 });
    await wait(300);
    await click(page, page.locator("button[type=submit]"));
    await wait(500);
    await click(page, page.locator("#new"));
    await page.keyboard.type("Ask a friend to review", { delay: 60 });
    await page.keyboard.press("Enter");
    await wait(600);
    await click(page, page.locator("label", { hasText: "Record a real site" }));
    await wait(700);
    await click(page, page.locator(".filters a[data-f=active]"));
    await wait(900);
    await click(page, page.locator(".filters a[data-f=done]"));
    await wait(900);
    await click(page, page.locator(".filters a[data-f=all]"));
    await wait(1000);
  },
  // bun.sh: walk through the benchmark tabs.
  async bun(page) {
    await wait(1200);
    for (const t of ["bun install", "Express", "Postgres", "WebSockets"]) {
      await click(page, page.locator("button:visible", { hasText: new RegExp("^" + t + "$") }).first());
      await wait(1500);
    }
    await page.mouse.move(640, 600, { steps: 10 });
    await wait(800);
  },
  // A real sign-up form with a made-up person typed in. Never submitted.
  async signup(page) {
    await wait(1000);
    const reject = page.locator("button:visible", { hasText: "Reject all" });
    if (await reject.count()) { await click(page, reject.first()); await wait(500); }
    await click(page, page.getByLabel("Email").first());
    await page.keyboard.type("jane.doe@example.com", { delay: 45 });
    await wait(300);
    await click(page, page.getByLabel("Full name").first());
    await page.keyboard.type("Jane Doe", { delay: 60 });
    await wait(1200);
  },
  // vercel.com/pricing: look at the plans, then search the feature table.
  async pricing(page) {
    await wait(1200);
    await page.mouse.move(900, 400, { steps: 14 });
    await wait(900);
    const q = page.getByPlaceholder("Search feature…").first();
    await q.scrollIntoViewIfNeeded();
    await wait(700);
    await click(page, q);
    await page.keyboard.type("SAML", { delay: 90 });
    await wait(1600);
    for (let i = 0; i < 10; i++) { await page.mouse.wheel(0, 30); await wait(50); }
    await wait(1500);
  },
  // Let the page settle; used for the two releases that get diffed.
  async still() {
    await wait(1500);
  },
};

(async () => {
  // DOMCAST_CDP_URL is the recorded page's ws URL; Playwright wants the browser endpoint.
  const browser = await chromium.connectOverCDP(new URL(process.env.DOMCAST_CDP_URL).origin.replace(/^ws/, "http"));
  const pages = browser.contexts().flatMap((c) => c.pages());
  const page = pages.find((p) => !p.url().startsWith("about:")) || pages[0];
  if (!page) throw new Error(`no page on ${process.env.DOMCAST_CDP_URL}`);
  await scenes[sceneName](page);
  process.exit(0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
