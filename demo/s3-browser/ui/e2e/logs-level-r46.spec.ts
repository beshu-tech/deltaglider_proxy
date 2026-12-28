/** UX hunt r46, R46-4: the log level column is one width, so the timestamps line up. */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'signs in through open auth');

const PASSWORD = 'testpass';

async function signIn(page: Page, baseURL: string | undefined, ui: 'classic' | 'next') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((v) => localStorage.setItem('dg-ui', v), ui);
}

test('R46-4: the timestamps of INFO, WARN and ERROR lines start at the same x', async ({ page, baseURL }, testInfo) => {
  await signIn(page, baseURL, 'next');
  await page.setViewportSize({ width: 1280, height: 800 });
  const levels = ['INFO', 'WARN', 'ERROR', 'DEBUG', 'INFO', 'WARN'];
  const entries = levels.map((level, i) => ({
    seq: levels.length - i, ts: new Date(Date.now() - i * 1000).toISOString(), level, target: 'deltaglider_proxy::x', message: `line ${i} ${level}`, fields: {},
  }));
  await page.route('**/_/api/admin/logs?*', (r) => r.fulfill({ json: { entries, last_seq: levels.length, boot_id: 'b', truncated: false, limit: 2000 } }));
  await page.goto('/_/admin/diagnostics/logs?ui=next');
  await expect(page.locator('.next-log__time')).toHaveCount(levels.length, { timeout: 30_000 });
  const lefts = await page.locator('.next-log__time').evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().left * 10) / 10));
  expect(lefts).toHaveLength(levels.length);
  expect(new Set(lefts).size, `time columns start at ${lefts.join(', ')}`).toBe(1);
  const cut = await page.locator('.next-log__level').evaluateAll((els) => els.filter((e) => e.scrollWidth > e.clientWidth + 1).length);
  expect(cut, 'a level and its icon fit the column').toBe(0);
  await page.screenshot({ path: testInfo.outputPath('logs-levels.png') });
});
