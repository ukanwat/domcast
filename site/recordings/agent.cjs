// The agent run on the landing page: the agent-native flow, start -> drive -> mark per step ->
// stop, on the demo app's docs. node agent.cjs <cdp-port> <out.dcast> (DOMCAST = the CLI binary,
// APP = the demo app's address).
const path = require('node:path');
const { chromium } = require(require.resolve('playwright', { paths: [path.join(__dirname, '../../packages/playwright')] }));
const { execFileSync } = require('node:child_process');
const B = process.env.DOMCAST; const [port, out] = process.argv.slice(2);
const { wait, click: clickEl, moveTo } = require('./pointer.cjs');
const dc = (...a) => { const o = execFileSync(B, a, { env: { ...process.env, CHROME_NO_SANDBOX: '1' } }).toString(); console.error('domcast', a[0], a[1] || '', '->', o.trim().slice(0, 120)); };
async function click(page, loc) { await clickEl(page, loc); }
(async () => {
  const br = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
  const page = br.contexts()[0].pages()[0];
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`${process.env.APP}/docs/`, { waitUntil: 'networkidle' });
  await wait(800);
  dc('start', '--cdp', port, '--session', 'agent', '--viewport', '1280x800', '--json', '-f');
  await wait(1000);
  dc('mark', 'navigate', '--label', 'Open "Plan a deep arrival"', '--session', 'agent');
  await click(page, page.locator('.topics a').first());
  await page.waitForLoadState('domcontentloaded');
  await page.locator('pre').first().waitFor({ state: 'visible', timeout: 15000 }).catch(() => {});
  await wait(1200);
  dc('mark', 'find', '--label', 'Find the code', '--session', 'agent');
  await moveTo(page, 700, 420);
  const code = page.locator('.code').first();
  // scroll like a reader: until the code sits clear of the page's floating nav
  for (let i = 0; i < 30 && (await code.boundingBox()).y > 190; i++) { await page.mouse.wheel(0, 60); await wait(70); }
  await wait(1500);
  dc('mark', 'copy', '--label', 'Copy the snippet', '--session', 'agent');
  await click(page, page.locator('[data-copy]').first());
  await wait(1800);
  dc('stop', '--session', 'agent', '-o', out, '--opt', '--json', '-f');
  await br.close();
})().catch((e) => { console.error(e); process.exit(1); });
