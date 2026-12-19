// The agent run on the landing page: the agent-native flow, start -> drive -> mark per step ->
// stop, on docs.stripe.com. node agent.cjs <cdp-port> <out.dcast> (DOMCAST = the CLI binary).
const path = require('node:path');
const { chromium } = require(require.resolve('playwright', { paths: [path.join(__dirname, '../../packages/playwright')] }));
const { execFileSync } = require('node:child_process');
const B = process.env.DOMCAST; const [port, out] = process.argv.slice(2);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const dc = (...a) => { const o = execFileSync(B, a, { env: { ...process.env, CHROME_NO_SANDBOX: '1' } }).toString(); console.error('domcast', a[0], a[1] || '', '->', o.trim().slice(0, 120)); };
async function click(page, loc) { const b = await loc.boundingBox(); await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 16 }); await wait(120); await page.mouse.down(); await page.mouse.up(); }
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
  await page.mouse.move(700, 420, { steps: 12 });
  dc('mark', 'find', '--label', 'Find the server code', '--session', 'stripe');
  for (let i = 0; i < 14; i++) { await page.mouse.wheel(0, 60); await wait(70); }
  await wait(1500);
  const code = page.locator('pre').first();
  if (await code.count()) {
    await code.scrollIntoViewIfNeeded(); await wait(600);
    dc('mark', 'copy', '--label', 'Copy the snippet', '--session', 'stripe');
    const b = await code.boundingBox();
    await page.mouse.move(b.x + 20, b.y + 14, { steps: 12 }); await page.mouse.down();
    await page.mouse.move(b.x + Math.min(b.width - 20, 420), b.y + 60, { steps: 20 }); await page.mouse.up();
  }
  await wait(1800);
  dc('stop', '--session', 'stripe', '-o', out, '--opt', '--json', '-f');
  await br.close();
})().catch((e) => { console.error(e); process.exit(1); });
