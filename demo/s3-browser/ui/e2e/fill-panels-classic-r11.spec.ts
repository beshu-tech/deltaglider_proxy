/**
 * R11-8: at 1280x600 the classic Logs and Users panels fill the admin pane under the page header: the pane itself does
 * not scroll (no second scroller around the log box or the user list), and the log box draws a window of the lines.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const LINES = 2000;

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
  await page.setViewportSize({ width: 1280, height: 600 });
}

/** The admin pane (the scroller around the page header): how much it holds beyond its own height. */
const paneOverflow = (page: Page, title: string) =>
  page.getByRole('heading', { name: title, exact: true }).first().evaluate((h) => {
    let pane: HTMLElement | null = h.parentElement;
    while (pane && !/(auto|scroll)/.test(getComputedStyle(pane).overflowY)) pane = pane.parentElement;
    return pane ? pane.scrollHeight - pane.clientHeight : -1;
  });

test('Logs: the pane does not scroll and the log box draws a window of the lines', async ({ page, baseURL }, testInfo) => {
  await signIn(page, baseURL);
  const entries = Array.from({ length: LINES }, (_, i) => ({
    seq: LINES - i, ts: new Date(Date.now() - i * 1000).toISOString(), level: 'INFO', target: 'deltaglider_proxy::x', message: `line ${i}`, fields: {},
  }));
  await page.route('**/_/api/admin/logs?*', (r) => r.fulfill({ json: { entries, last_seq: LINES, boot_id: 'b', truncated: false, limit: 2000 } }));
  await page.goto('/_/admin/diagnostics/logs?ui=classic');
  await expect(page.getByText('line 0', { exact: true })).toBeVisible({ timeout: 30_000 });
  expect(await paneOverflow(page, 'System logs')).toBe(0);
  expect(await page.locator('[data-index]').count()).toBeLessThan(100);
  await page.screenshot({ path: testInfo.outputPath('logs-1280x600.png') });
});

test('Users: the pane does not scroll around the user list', async ({ page, baseURL }, testInfo) => {
  await signIn(page, baseURL);
  const users = Array.from({ length: 30 }, (_, i) => ({
    id: i + 1, name: `user-${i}`, access_key_id: `key${String(i).padStart(4, '0')}`, enabled: true, created_at: '2026-12-21 22:01:39',
    permissions: [{ id: i + 1, effect: 'Allow', actions: ['*'], resources: ['*'] }], group_ids: [], auth_source: 'local', version: `v${i}`,
  }));
  await page.route('**/_/api/admin/users', (r) => (r.request().method() === 'GET' ? r.fulfill({ json: users }) : r.continue()));
  await page.goto('/_/admin/access/users?ui=classic');
  await expect(page.getByText('user-0', { exact: true })).toBeVisible({ timeout: 30_000 });
  expect(await paneOverflow(page, 'Users')).toBe(0);
  await page.screenshot({ path: testInfo.outputPath('users-1280x600.png') });
});
