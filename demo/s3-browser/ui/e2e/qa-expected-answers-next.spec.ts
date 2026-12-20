/**
 * QA pass, expected answers in both interfaces: once signed in, a page load makes no request that the server
 * answers with an error and logs no console error (R2-37), also with no S3 keys in the session. Nightly; it
 * skips itself without QA_REGRESSION=1.
 */
import { test, expect, request, type Page } from './fixtures';

const PASSWORD = 'testpass';
const UIS = ['classic', 'next'] as const;
type Ui = (typeof UIS)[number];
const VIEWS: Record<Ui, string[]> = {
  classic: ['/_/admin/dashboard', '/_/browse', '/_/admin/storage/backends'],
  next: ['/_/admin/dashboard?ui=next', '/_/browse?ui=next', '/_/admin/storage/backends?ui=next'],
};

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


/** Load each view of `ui` in a page that holds a session; `signIn`: sign in first with the admin password. */
async function loadViews(page: Page, ui: Ui, signIn: boolean) {
  await page.addInitScript((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(VIEWS[ui][0]);
  if (signIn) {
    await page.getByLabel(/^admin password$/i).fill(PASSWORD);
    await page.getByRole('button', { name: /^sign in$/i }).click();
  }
  await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible({ timeout: 30_000 });
  await page.waitForLoadState('networkidle');
  const seen = watch(page);
  for (const view of VIEWS[ui]) {
    await page.goto(view);
    await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible({ timeout: 30_000 });
    await page.waitForLoadState('networkidle');
  }
  return seen;
}

for (const ui of UIS) {
  test(`${ui}, bootstrap access: a signed-in admin loads the views with no error answer and no console error`, async ({ page }) => {
    expect(await loadViews(page, ui, true)).toEqual([]);
  });
}

for (const ui of UIS) {
  test(`${ui}, a session with no stored S3 keys: no error answer and no console error`, async ({ page }) => {
    const first = VIEWS[ui][0];
    await page.addInitScript((v) => localStorage.setItem('dg-ui', v), ui);
    await page.goto(first);
    await page.getByLabel(/^admin password$/i).fill(PASSWORD);
    await page.getByRole('button', { name: /^sign in$/i }).click();
    await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible({ timeout: 30_000 });
    // The sign-in's own restore read may still be in flight: let it end, or its 200 lands after the delete below.
    await page.waitForLoadState('networkidle');
    // The state of a password sign-in that the S3 API refuses (deny-all, an IAM-only proxy): no keys in the session.
    expect((await page.request.delete('/_/api/admin/session/s3-credentials')).ok()).toBe(true);
    const asked: string[] = [];
    page.on('response', (r) => r.url().endsWith('/session/s3-credentials') && asked.push(`${r.request().method()} ${r.status()}`));
    const seen = await loadViews(page, ui, false);
    expect(asked.length).toBeGreaterThan(0);
    expect(asked.filter((a) => !a.endsWith(' 204'))).toEqual([]);
    expect(seen).toEqual([]);
  });
}

for (const ui of UIS) {
  test(`${ui}, IAM access: the admin password session holds no S3 keys, and that is no error`, async ({ page, baseURL }) => {
    // A first IAM user ends the bootstrap pair: a password sign-in then stores no S3 keys in the session.
    const api = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
    expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
    const made = await api.post('/_/api/admin/users', { data: { name: 'qa-expected', enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] } });
    // The second interface finds the user of the first.
    expect(made.ok() || made.status() === 409, await made.text()).toBe(true);
    await api.dispose();
    // The key form of the IAM sign-in has no password field: take the session of an API password login.
    const fresh = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
    expect((await fresh.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
    await page.context().addCookies((await fresh.storageState()).cookies);
    await fresh.dispose();
    expect(await loadViews(page, ui, false)).toEqual([]);
  });
}
