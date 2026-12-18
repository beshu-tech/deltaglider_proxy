/**
 * QA pass, expected answers on the new interface (?ui=next): once signed in, a page load makes no request that
 * the server answers with an error and logs no console error (R2-37). Nightly; it skips itself without QA_REGRESSION=1.
 */
import { test, expect, request, type Page } from './fixtures';

const PASSWORD = 'testpass';
const VIEWS = ['/_/admin/dashboard?ui=next', '/_/browse?ui=next', '/_/admin/storage/backends?ui=next'];

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.use({ actionTimeout: 15_000 });
test.describe.configure({ mode: 'serial' });

/** Failed responses and console errors from now on. */
function watch(page: Page) {
  const seen: string[] = [];
  page.on('response', (r) => r.status() >= 400 && seen.push(`${r.request().method()} ${new URL(r.url()).pathname}: HTTP ${r.status()}`));
  page.on('console', (m) => m.type() === 'error' && seen.push(`console: ${m.text()}`));
  page.on('pageerror', (e) => seen.push(`pageerror: ${e.message}`));
  return seen;
}

/** Load each view in a signed-in page; `signIn` false: the page already holds a session cookie. */
async function loadViews(page: Page, signIn = true) {
  await page.goto(VIEWS[0]);
  if (signIn) {
    await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign In' }).click();
  }
  await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible({ timeout: 30_000 });
  const seen = watch(page);
  for (const view of VIEWS) {
    await page.goto(view);
    await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible({ timeout: 30_000 });
    await page.waitForLoadState('networkidle');
  }
  return seen;
}

test('bootstrap access: a signed-in admin loads the views with no error answer and no console error', async ({ page }) => {
  expect(await loadViews(page)).toEqual([]);
});

test('a session with no stored S3 keys: asking for them is no error answer and no console error', async ({ page }) => {
  await page.goto(VIEWS[0]);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible({ timeout: 30_000 });
  // The state of a password sign-in that the S3 API refuses (deny-all, an IAM-only proxy): no keys in the session.
  expect((await page.request.delete('/_/api/admin/session/s3-credentials')).ok()).toBe(true);
  const asked: string[] = [];
  page.on('response', (r) => r.url().endsWith('/session/s3-credentials') && asked.push(`${r.request().method()} ${r.status()}`));
  const seen = await loadViews(page, false);
  expect(asked.length).toBeGreaterThan(0);
  // Only the answer to this request: the S3 list of a session with no keys is its own matter.
  expect([...asked.filter((a) => !a.endsWith(' 204')), ...seen.filter((e) => e.includes('s3-credentials'))]).toEqual([]);
});

test('IAM access: the admin password session holds no S3 keys, and that is no error answer', async ({ page, baseURL }) => {
  // A first IAM user ends the bootstrap pair: a password sign-in then stores no S3 keys in the session.
  const api = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const made = await api.post('/_/api/admin/users', { data: { name: 'qa-expected', enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] } });
  expect(made.ok(), await made.text()).toBe(true);
  // The key form of the IAM sign-in has no password field: take the session of an API password login.
  const fresh = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await fresh.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  await page.context().addCookies((await fresh.storageState()).cookies);
  await api.dispose();
  await fresh.dispose();
  expect(await loadViews(page, false)).toEqual([]);
});
