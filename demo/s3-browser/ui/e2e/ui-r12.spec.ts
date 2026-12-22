/**
 * UX hunt r12, layout and feedback, in a real browser: a stacked table has no header over its cards (R12-4),
 * a relative time never leaves "ago" alone on a line (R12-6), a refused user name is in view and has focus (R11-2),
 * and the classic lifecycle drawer never shows the missing-rule state while it closes (R12-5).
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R12_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};
const NOW = Math.floor(Date.now() / 1000);

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

const eventRow = (id: number, over: Record<string, unknown>) => ({
  id, kind: 'ObjectCreated', bucket: 'releases', key: `builds/app-${id}.tar.gz`, source: 'api', occurred_at: NOW - 600, payload: null,
  status: 'failed', attempts: 5, next_attempt_at: null, claimed_by: null, claimed_at: null, delivered_at: null, created_at: NOW - 600, deliveries: [],
  last_error: 'webhook sink-fail: webhook returned HTTP 500 Internal Server Error', ...over,
});
const OUTBOX = {
  rows: [eventRow(2, {}), eventRow(1, { status: 'delivered', attempts: 1, delivered_at: NOW - 500, last_error: null })],
  counts: { pending: 0, in_progress: 0, delivered: 1, failed: 1 }, total: 2, limit: 100, offset: 0, status: null, sort: 'occurred_at', order: 'desc',
  delivery_enabled: true, delivery_active: true, delivery_state: 'active',
};

test.describe('390 px', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('next Event Log: the stacked rows have no header row in sight', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.route('**/_/api/admin/event-outbox?*', (route) => route.fulfill({ json: OUTBOX }));
    await page.goto('/_/admin/integrations/event-outbox?ui=next');
    const table = page.getByRole('table', { name: 'Events' });
    await expect(table.getByText('builds/app-2.tar.gz')).toBeVisible({ timeout: 30_000 });
    const head = await table.locator('thead').evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { w: r.width, h: r.height, clip: getComputedStyle(el).clipPath };
    });
    expect(head.w).toBeLessThanOrEqual(1);
    expect(head.h).toBeLessThanOrEqual(1);
    expect(head.clip).not.toBe('none');
    // A screen reader still has the column names.
    await expect(table.getByRole('columnheader', { name: 'Object' })).toHaveCount(1);
    await shot(page, 'event-log-390');
  });

  test('next Sessions: no line of a row starts with "ago"', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    const sessions = [43, 2, 17, 59].map((m, i) => ({
      id: `sess-${i}-0123456789abcdef`, ip: `10.0.0.${i + 1}`, age_secs: m * 60 + (i === 1 ? 7200 : 0), admin_gui: false, auth: 'iam_browser', identity: 'AKDANA', current: i === 0,
    }));
    await page.route('**/_/api/admin/sessions', (route) => (route.request().method() === 'GET' ? route.fulfill({ json: { sessions: sessions } }) : route.continue()));
    await page.goto('/_/admin/access/sessions?ui=next');
    const table = page.getByRole('table', { name: 'Sessions' });
    await expect(table).toBeVisible({ timeout: 30_000 });
    // Every "ago" shares its line with the time before it.
    const orphans = await table.evaluate((root) => {
      const out: string[] = [];
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let n = walker.nextNode(); n; n = walker.nextNode()) {
        const text = n.textContent ?? '';
        const at = text.indexOf('ago');
        if (at < 1) continue;
        const range = document.createRange();
        range.setStart(n, at);
        range.setEnd(n, at + 3);
        const word = range.getBoundingClientRect();
        range.setStart(n, at - 2);
        range.setEnd(n, at - 1);
        const before = range.getBoundingClientRect();
        if (Math.abs(word.top - before.top) > 2) out.push(text.trim());
      }
      return out;
    });
    expect(orphans).toEqual([]);
    expect(await table.getByText(/\d+m.ago/).count()).toBeGreaterThan(0);
    await shot(page, 'sessions-390');
  });
});

test('classic New user: a name that exists is in view and has focus after Create user', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 560 });
  await page.route('**/_/api/admin/users', (route) => {
    if (route.request().method() === 'POST') return route.fulfill({ status: 409, json: { error: 'conflict', message: 'A user with this name exists' } });
    // One user exists, so the first-user question does not come before the create.
    return route.fulfill({ json: [{ id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], auth_source: 'local', version: 'v1' }] });
  });
  await page.goto('/_/admin/access/users?ui=classic');
  await page.getByTestId('md-new-users').click();
  const name = page.getByRole('textbox', { name: 'Name' });
  await name.fill('dana');
  const create = page.getByRole('button', { name: 'Create user' });
  await create.scrollIntoViewIfNeeded();
  await create.click();
  const error = page.getByTestId('field-error');
  await expect(error).toHaveText('A user with this name exists');
  await expect(name).toBeFocused();
  const inView = await error.evaluate((el) => {
    const r = el.getBoundingClientRect();
    return r.top >= 0 && r.bottom <= window.innerHeight;
  });
  expect(inView, 'the message is inside the viewport').toBe(true);
  await shot(page, 'classic-dup-user-1280x560');
});

test('classic Lifecycle: the drawer never shows the missing-rule state while it closes after Apply and Persist', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.addInitScript(() => {
    (window as unknown as { __ghost: number }).__ghost = 0;
    new MutationObserver(() => {
      if (document.body?.textContent?.includes('This rule no longer exists')) (window as unknown as { __ghost: number }).__ghost += 1;
    }).observe(document, { childList: true, subtree: true, characterData: true });
  });
  await page.goto('/_/admin/storage/lifecycle?ui=classic');
  await expect(page.getByRole('heading', { level: 2, name: /^Lifecycle/ })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'New lifecycle rule' }).click();
  const drawer = page.getByRole('dialog').last();
  await drawer.getByRole('textbox').first().fill('r12-flash');
  await drawer.getByPlaceholder('prod-artifacts').fill('r12-missing-bucket');
  await drawer.getByPlaceholder('builds/releases/').fill('logs/');
  await drawer.getByRole('button', { name: /Review & apply/ }).click();
  const review = page.getByRole('dialog').filter({ hasText: 'Lifecycle plan' });
  await review.getByRole('button', { name: 'Apply and persist changes' }).click();
  await expect(review).toBeHidden({ timeout: 15_000 });
  await expect(drawer).toBeHidden({ timeout: 15_000 });
  expect(await page.evaluate(() => (window as unknown as { __ghost: number }).__ghost)).toBe(0);
  await shot(page, 'classic-lifecycle-after-apply');
});
