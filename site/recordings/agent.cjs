// The agent run on the landing page: the agent-native flow, start -> drive -> mark per step ->
// stop, on docs.stripe.com. node agent.cjs <cdp-port> <out.dcast> (DOMCAST = the CLI binary).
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
  await page.goto('https://docs.stripe.com/payments', { waitUntil: 'load' });
  await wait(1500);
  const rej = page.locator('button', { hasText: 'Reject all' });
  if (await rej.count()) await rej.first().click();
  await wait(600);
  dc('start', '--cdp', port, '--session', 'stripe', '--viewport', '1280x800', '--json', '-f');
  await wait(1000);
  dc('mark', 'navigate', '--label', 'Open "Accept a payment"', '--session', 'stripe');
  await click(page, page.getByRole('link', { name: 'Accept a payment', exact: true }).first());
  await page.waitForLoadState('domcontentloaded');
  await page.locator('pre').first().waitFor({ state: 'visible', timeout: 15000 }).catch(() => {});
  await wait(1200);
  // Mark first, then move: make.sh cuts the load wait up to just before this mark, so the
  // pointer must still be at rest there (a move split by the cut would jump).
  dc('mark', 'find', '--label', 'Find the server code', '--session', 'stripe');
  await moveTo(page, 700, 420);
  for (let i = 0; i < 14; i++) { await page.mouse.wheel(0, 60); await wait(70); }
  await wait(1500);
  const code = page.locator('pre').first();
  if (await code.count()) {
    await code.scrollIntoViewIfNeeded(); await wait(600);
    dc('mark', 'copy', '--label', 'Copy the snippet', '--session', 'stripe');
    const b = await code.boundingBox();
    await moveTo(page, b.x + 20, b.y + 14); await page.mouse.down();
    await moveTo(page, b.x + Math.min(b.width - 20, 420), b.y + 60, { ms: 700 }); await page.mouse.up();
  }
  await wait(1800);
  dc('stop', '--session', 'stripe', '-o', out, '--opt', '--json', '-f');
  await br.close();
})().catch((e) => { console.error(e); process.exit(1); });
