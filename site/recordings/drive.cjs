// Drives the tab that `domcast rec ... -- node drive.cjs <scene>` opened, over the
// CDP endpoint domcast exports as DOMCAST_CDP_URL. Used to make the site's recordings.
const path = require("node:path");
const { chromium } = require(require.resolve("playwright", { paths: [path.join(__dirname, "../../packages/playwright")] }));

const scene = process.argv[2];
const sceneName = scene;
const { wait, moveToEl, click, moveTo: moveXY } = require("./pointer.cjs");
const moveTo = (page, locator, opts) => moveToEl(page, locator, opts);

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
  // The app in use: try a ship by hand, let the board settle the rest, look a ship up, play the
  // day, then open the release notes (their version number is what make.sh patches later).
  async release(page) {
    await wait(900);
    const ship = await page.locator("[data-ship=Aldis]").boundingBox();
    const from = { x: ship.x + 60, y: ship.y + ship.height / 2 };
    await moveXY(page, from.x, from.y);
    await page.mouse.down();
    await moveXY(page, from.x + 38, from.y, { ms: 700, bend: 0 });
    await page.mouse.up();
    await wait(1000);
    await click(page, page.locator("[data-settle]"));
    await wait(1900);
    await click(page, page.locator("[data-find]"));
    await page.keyboard.type("great skua", { delay: 70 });
    await wait(500);
    await page.keyboard.press("Enter");
    await wait(1200);
    await click(page, page.locator("[data-run]"));
    await wait(6600);
    await click(page, page.locator(".rel button"));
    await wait(1800);
  },
  // Everything a page can be made of: WebGL, a video, a closed shadow root, a frame from another
  // site, nested scrollers, a native dialog with every form control, a popover, a theme change.
  async harbour(page) {
    await wait(700);
    await click(page, page.locator("[data-go=harbour]"));
    await wait(2000); // the camera swings in
    await click(page, page.locator("[data-cam=play]"));
    await wait(500);
    const r = await page.locator(".hb-hour input").boundingBox(), at = (h) => r.x + 15 + (r.width - 30) * (h / 23.75), y = r.y + r.height / 2;
    await moveXY(page, at(7.5), y);
    await page.mouse.down();
    await moveXY(page, at(16.5), y, { ms: 1500, bend: 0 });
    await page.mouse.up();
    await wait(600);
    const f = await page.locator(".chart").boundingBox();
    await click(page, page.frameLocator(".chart").locator("button").first());
    await wait(500);
    await moveXY(page, f.x + 90, f.y + 80);
    await page.mouse.down(); await moveXY(page, f.x + 150, f.y + 60, { ms: 500, bend: 0 }); await page.mouse.up();
    await wait(700);
    await click(page, page.locator("[data-go=arrivals]"));
    await moveXY(page, 700, 480);
    await scroll(page, 330, 12);
    await wait(400);
    await click(page, page.locator("[data-book]"));
    await click(page, page.locator("[name=ship]"));
    await page.keyboard.type("Solveig", { delay: 60 });
    await page.locator("[name=berth]").selectOption("C3");
    await click(page, page.locator("[name=tugs]"));
    await click(page, page.locator(".note"));
    await page.keyboard.type("Bow thruster is out.", { delay: 40 });
    await wait(600);
    await click(page, page.locator(".book [type=submit]"));
    await wait(1500);
    await click(page, page.locator(".status"));
    await wait(900);
    await page.keyboard.press("Escape");
    await click(page, page.locator("[data-settings]"));
    await click(page, page.locator("[data-theme-seg] [data-v=dark]"));
    await wait(600);
    await click(page, page.locator(".prefs [data-close]"));
    await click(page, page.locator("[data-go=harbour]"));
    await wait(2400);
  },
  // A sign-up form with a made-up person typed in. Never submitted.
  async signup(page) {
    await wait(1000);
    await click(page, page.locator("#email"));
    await page.keyboard.type("jane.doe@example.com", { delay: 45 });
    await wait(300);
    await click(page, page.locator("#name"));
    await page.keyboard.type("Jane Doe", { delay: 60 });
    await wait(1200);
  },
  // Two fields: the player's focus test (packages/player/tests/fixtures/focus-invite.dcast).
  async focus(page) {
    await wait(300);
    await click(page, page.locator("#invite-email"));
    await page.keyboard.type("jane.doe@example.com", { delay: 45 });
    await wait(2600); // the 5 s keyframe falls here: Email has the focus in it, the move comes after
    await click(page, page.locator("#invite-name"));
    await page.keyboard.type("Jane Doe", { delay: 60 });
    await wait(1200);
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
