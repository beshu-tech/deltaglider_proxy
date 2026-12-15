/**
 * QA pass, System Logs on the new interface (?ui=next), against a real proxy (scripts/qa-e2e.sh, bootstrap
 * mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Follow loads the backlog, then opens the stream after its `last_seq`: a line the proxy writes later shows once, and
 * the page names no lost line. A level that is no level name answers 400.
 */
import { test, expect, request, type Page } from './fixtures';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
const LOGS = '/_/admin/diagnostics/logs?ui=next';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

async function signIn(page: Page) {
  await page.goto(LOGS);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'System Logs' })).toBeVisible({ timeout: 30_000 });
}

test('Follow starts the stream after the backlog: a new line shows once, with no lost lines', async ({ page }) => {
  await signIn(page);
  const list = page.getByRole('list', { name: 'Log lines' });
  await expect(list).toBeVisible();
  const streamUrl = page.waitForRequest((r) => r.url().includes('/logs/stream'));
  // A user presses the row (its label); the input inside is hidden.
  await page.getByText('Follow', { exact: true }).click();
  await expect(page.getByRole('switch', { name: /^Follow/ })).toBeChecked();
  expect(new URL((await streamUrl).url()).searchParams.get('after')).toMatch(/^\d+$/);
  // A refused sign-in writes an audit line at INFO.
  const ctx = await request.newContext({ baseURL: BASE, extraHTTPHeaders: { Origin: BASE } });
  const bad = await ctx.post('/_/api/admin/login', { data: { password: 'not-the-password' } });
  expect(bad.ok()).toBe(false);
  await ctx.dispose();
  const lines = list.getByRole('listitem').filter({ hasText: 'login_failed' });
  await expect(lines.first()).toBeVisible({ timeout: 15_000 });
  await expect(lines).toHaveCount(1);
  await expect(page.getByText(/were not sent/)).toHaveCount(0);
  await expect(page.getByText(/The proxy restarted/)).toHaveCount(0);
});

test('a level that is no level name answers 400, not every level', async ({ page }) => {
  await signIn(page);
  const res = await page.request.get('/_/api/admin/logs?level=warning');
  expect(res.status()).toBe(400);
  const ok = await page.request.get('/_/api/admin/logs?level=warn&limit=5');
  expect(ok.status()).toBe(200);
  const body = (await ok.json()) as { entries: unknown[]; truncated: boolean; last_seq: number; boot_id: string };
  expect(body.boot_id).toMatch(/^[0-9a-f-]{36}$/);
  expect(typeof body.truncated).toBe('boolean');
  expect(body.last_seq).toBeGreaterThan(0);
});
