/**
 * R12: an IAM admin rotates its own secret key, in both interfaces. The new key shows, the browser stays signed in
 * with it, and the new key signs in where the old one does not.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { request as playwrightRequest, type APIRequestContext, type Page } from '@playwright/test';
import { test, expect } from './fixtures';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

/** Makes an IAM admin with the admin password, then signs this browser in as it. */
async function signInAsNewAdmin(page: Page, baseURL: string, name: string, ak: string, sk: string) {
  const api = page.context().request;
  const headers = { Origin: baseURL };
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD }, headers })).ok()).toBe(true);
  const made = await api.post('/_/api/admin/users', {
    data: { name, access_key_id: ak, secret_access_key: sk, enabled: true, permissions: [{ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'] }] },
    headers,
  });
  expect(made.ok(), await made.text()).toBe(true);
  expect((await api.post('/_/api/admin/login-as', { data: { access_key_id: ak, secret_access_key: sk }, headers })).ok()).toBe(true);
}

async function signInStatus(baseURL: string, ak: string, sk: string): Promise<number> {
  const fresh: APIRequestContext = await playwrightRequest.newContext({ baseURL });
  const r = await fresh.post('/_/api/admin/login-as', { data: { access_key_id: ak, secret_access_key: sk }, headers: { Origin: baseURL } });
  await fresh.dispose();
  return r.status();
}

/** The browser is still signed in as the admin: an admin page loads with no sign-in form. */
async function expectStillSignedIn(page: Page, ui: 'next' | 'classic') {
  await page.goto(`/_/admin/access/users?ui=${ui}`);
  await expect(page.getByText(/Sign in again|Session expired/i)).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: /Secret Access Key|Admin password/i })).toHaveCount(0);
  const who = await page.context().request.get('/_/api/admin/session');
  expect(((await who.json()) as { admin_gui?: boolean }).admin_gui, 'an admin session after the rotation').toBe(true);
}

test('next: Rotate Secret Key of your own user shows the new key and keeps you signed in', async ({ page, baseURL }) => {
  const base = baseURL ?? '';
  const [name, ak, sk] = ['own-key-next', 'ownkeynext0001', 'ownkey-next-secret-0123456789'];
  await signInAsNewAdmin(page, base, name, ak, sk);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto('/_/admin/access/users?ui=next');
  await page.getByText(name, { exact: true }).first().click();
  await page.getByRole('button', { name: /Rotate Secret Key/ }).click();
  const answer = page.waitForResponse((r) => r.request().method() === 'PUT' && /\/_\/api\/admin\/users\/\d+$/.test(new URL(r.url()).pathname));
  await page.getByRole('dialog').or(page.getByRole('alertdialog')).getByRole('button', { name: 'Rotate Secret Key' }).click();
  const newSk = ((await (await answer).json()) as { secret_access_key: string }).secret_access_key;
  const shown = page.getByRole('dialog', { name: 'Secret Key Rotated' });
  await expect(shown).toBeVisible({ timeout: 30_000 });
  await shown.getByRole('button', { name: 'Show Secret Key' }).click();
  await expect(shown.getByText(newSk)).toBeVisible();
  await expect(page.getByText(/Sign in again|Session expired/i)).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath('own-key-next.png') });
  await expectStillSignedIn(page, 'next');
  expect(await signInStatus(base, ak, sk), 'the old secret').toBe(403);
  expect(await signInStatus(base, ak, newSk), 'the new secret').toBe(200);
});

test('classic: a new secret for your own user shows the new key and keeps you signed in', async ({ page, baseURL }) => {
  const base = baseURL ?? '';
  const [name, ak, sk] = ['own-key-classic', 'ownkeyclassic01', 'ownkey-classic-secret-0123456789'];
  await signInAsNewAdmin(page, base, name, ak, sk);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto('/_/admin/access/users?ui=classic');
  await page.getByText(name, { exact: true }).first().click();
  await page.getByRole('button', { name: 'Generate random secret' }).click();
  await page.getByRole('button', { name: 'Save user' }).click();
  const answer = page.waitForResponse((r) => r.request().method() === 'PUT' && /\/_\/api\/admin\/users\/\d+$/.test(new URL(r.url()).pathname));
  await page.getByRole('button', { name: 'Update credentials' }).click();
  const newSk = ((await (await answer).json()) as { secret_access_key: string }).secret_access_key;
  const shown = page.getByRole('dialog').filter({ hasText: 'Credentials updated: save them now' });
  await expect(shown).toBeVisible({ timeout: 30_000 });
  await expect(page.getByText(/Sign in again|Session expired/i)).toHaveCount(0);
  await page.screenshot({ path: test.info().outputPath('own-key-classic.png') });
  await expectStillSignedIn(page, 'classic');
  expect(await signInStatus(base, ak, sk), 'the old secret').toBe(403);
  expect(await signInStatus(base, ak, newSk), 'the new secret').toBe(200);
});
