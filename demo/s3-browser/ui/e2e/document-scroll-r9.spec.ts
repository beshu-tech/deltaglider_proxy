/**
 * R9-1: the page never scrolls, only the panes in it do. A visually hidden table (position: absolute) in an
 * unpositioned scroller belongs to the page and leaves a blank area below the app, so the document must be
 * as tall as the window on every next page.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const PAGES = [
  'dashboard', 'diagnostics/trace', 'diagnostics/delta-efficiency', 'diagnostics/audit', 'diagnostics/logs',
  'access/credentials', 'access/users', 'access/groups', 'access/external-auth', 'access/admission', 'access/sessions',
  'storage/backends', 'storage/buckets', 'storage/replication', 'storage/lifecycle', 'jobs',
  'integrations/event-delivery', 'integrations/event-outbox', 'system',
].map((p) => `/_/admin/${p}`);

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

for (const size of [{ width: 1280, height: 900 }, { width: 390, height: 844 }]) {
  test(`the document is as tall as the window on every next page at ${size.width}px`, async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await signIn(page, baseURL);
    await page.setViewportSize(size);
    const taller: string[] = [];
    for (const path of PAGES) {
      await page.goto(`${path}?ui=next`);
      await expect(page.locator('.next-main').first()).toBeVisible({ timeout: 30_000 });
      await page.waitForLoadState('networkidle', { timeout: 5_000 }).catch(() => undefined);
      // The Dashboard draws its charts, and their hidden tables, after its first answers.
      if (path.endsWith('/dashboard')) await expect(page.locator('.kit-sr-only table').first()).toBeAttached({ timeout: 30_000 });
      await page.waitForTimeout(300);
      const height = await page.evaluate(() => document.documentElement.scrollHeight);
      if (height > size.height) taller.push(`${path}: ${height} > ${size.height}`);
    }
    expect(taller).toEqual([]);
  });
}
