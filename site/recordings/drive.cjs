// Drives the tab that `domcast rec ... -- node drive.cjs <scene>` opened, over the
// CDP endpoint domcast exports as DOMCAST_CDP_URL. Used to make the site's recordings.
const path = require("node:path");
const { chromium } = require(require.resolve("playwright", { paths: [path.join(__dirname, "../../packages/playwright")] }));

const scene = process.argv[2];
const sceneName = { npr: "read", danluu: "read" }[scene] || scene;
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
  async hn(page) {
    await wait(1000);
    await moveTo(page, page.locator(".titleline").nth(2));
    await scroll(page, 900);
    await wait(700);
    await scroll(page, -500);
    await wait(500);
    const comments = page.locator(".subline a", { hasText: /comment/ }).first();
    await click(page, comments);
    await page.waitForLoadState("domcontentloaded");
    await wait(1500);
    await scroll(page, 700);
    await wait(1200);
  },
  // A plain reading session: scroll, rest on a link, scroll back.
  async read(page) {
    await wait(1000);
    await scroll(page, 500);
    await wait(800);
    const link = await page.evaluateHandle(() =>
      [...document.querySelectorAll("a[href]")].find((a) => {
        const r = a.getBoundingClientRect();
        return r.top > 120 && r.bottom < innerHeight - 40 && r.width > 0;
      }),
    );
    if (link.asElement()) await moveTo(page, link.asElement());
    await wait(1200);
    await scroll(page, 600);
    await wait(800);
    await scroll(page, -1100);
    await wait(1000);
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
