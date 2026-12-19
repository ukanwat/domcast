// Human-like pointer movement for the scene drivers: dense samples (~60 Hz) along an eased,
// slightly curved path, a short settle before pressing, and a real press/release. Recordings made
// this way give the player enough pointer samples to draw a smooth cursor.
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const state = new WeakMap(); // page -> last pointer position

async function moveTo(page, x, y, opts = {}) {
  const from = state.get(page) || { x: x - 180, y: y + 120 };
  const dx = x - from.x, dy = y - from.y, dist = Math.hypot(dx, dy);
  const ms = opts.ms ?? Math.min(900, Math.max(280, 180 + dist * 0.9));
  // a gentle arc: offset the midpoint perpendicular to the path by up to 8% of its length
  const bend = (opts.bend ?? 0.08) * dist * (dx >= 0 ? 1 : -1);
  const nx = dist ? -dy / dist : 0, ny = dist ? dx / dist : 0;
  const ease = (u) => (u < 0.5 ? 4 * u * u * u : 1 - Math.pow(-2 * u + 2, 3) / 2);
  // The path follows the clock: each move waits for the page, and a busy page gets fewer samples,
  // not a slower hand.
  for (const t0 = performance.now(); ; ) {
    const at = performance.now(), u = ease(Math.min(1, (at - t0 + 16) / ms)), arc = Math.sin(Math.PI * u) * bend;
    await page.mouse.move(from.x + dx * u + nx * arc, from.y + dy * u + ny * arc);
    if (at - t0 + 16 >= ms) break;
    await wait(Math.max(0, 16 - (performance.now() - at)));
  }
  state.set(page, { x, y });
  await wait(opts.settle ?? 140);
}

async function clickAt(page, x, y, opts) {
  await moveTo(page, x, y, opts);
  await page.mouse.down();
  await wait(70);
  await page.mouse.up();
}

async function moveToEl(page, locator, opts) {
  const b = await locator.boundingBox();
  await moveTo(page, b.x + b.width / 2, b.y + b.height / 2, opts);
}
async function click(page, locator, opts) {
  const b = await locator.boundingBox();
  await clickAt(page, b.x + b.width / 2, b.y + b.height / 2, opts);
}

module.exports = { wait, moveTo, clickAt, moveToEl, click };
