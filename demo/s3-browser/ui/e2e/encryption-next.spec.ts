/**
 * Smoke of the encryption change on the new interface (?ui=next): a bucket with one object gets a
 * bucket key (the key shows once, the last 6 characters confirm it), the review names the
 * conversion, the apply is one conditional write, and the object still reads back. Then the bucket
 * is turned off, which needs the downgrade confirmation.
 */
import { test, expect, request, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = `enc-next-${Date.now().toString(36)}`;
const BODY = 'plain text that the proxy will encrypt '.repeat(50);

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

async function policy(baseURL: string | undefined): Promise<{ encryption?: { mode?: string; key_id?: string } } | undefined> {
  const ctx = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await ctx.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const section = (await (await ctx.get('/_/api/admin/config/section/storage')).json()) as { buckets?: Record<string, { encryption?: { mode?: string; key_id?: string } }> };
  await ctx.dispose();
  return section.buckets?.[BUCKET];
}

test.beforeAll(async ({ baseURL }) => {
  const api = await request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  expect((await api.put(`/${BUCKET}/a.txt`, { data: BODY })).ok()).toBe(true);
  await api.dispose();
});

test.afterAll(async ({ baseURL }) => {
  const api = await request.newContext({ baseURL });
  await api.delete(`/${BUCKET}/a.txt`);
  await api.delete(`/${BUCKET}`);
  await api.dispose();
  // The policy of the bucket stays in the config: a later spec that adds a backend would be refused.
  const ctx = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await ctx.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  await ctx.put('/_/api/admin/config/section/storage', { data: { buckets: { [BUCKET]: null } } });
  await ctx.dispose();
});

test('a bucket gets a key, converts, and turns off with a confirmation', async ({ page, baseURL }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await signIn(page, `/_/admin/storage/buckets/${BUCKET}?ui=next`);
  await expect(page.getByRole('heading', { level: 1, name: BUCKET })).toBeVisible({ timeout: 30_000 });
  expect(await page.locator('a[href*="ui=classic"]').count()).toBe(0);

  await page.getByRole('button', { name: 'Change Encryption…' }).click();
  const dialog = page.getByRole('dialog', { name: `Change Encryption of ${BUCKET}` });
  await dialog.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /Encrypt With a Bucket Key/ }) }).click();
  const key = (await dialog.innerText()).match(/\b[0-9a-f]{64}\b/)?.[0];
  expect(key, 'the dialog shows the key once').toBeTruthy();
  await expect(dialog.getByRole('button', { name: 'Review' })).toBeDisabled();
  await dialog.getByRole('textbox', { name: /Last 6 Characters of the Key/ }).fill(key!.slice(-6));
  await dialog.getByRole('button', { name: 'Review' }).click();

  const review = page.getByRole('dialog', { name: `Review the Encryption of ${BUCKET}` });
  await expect(review.getByText(/already in bucket .* (is|are) not encrypted yet/)).toBeVisible({ timeout: 30_000 });
  const applied = page.waitForResponse((r) => r.request().method() === 'PUT' && new URL(r.url()).pathname === '/_/api/admin/config/section/storage');
  await review.getByRole('button', { name: 'Apply Encryption' }).click();
  expect((await applied).status()).toBeLessThan(300);

  await expect.poll(async () => (await policy(baseURL))?.encryption?.mode, { timeout: 30_000 }).toBe('aes256-gcm-proxy');
  const api = await request.newContext({ baseURL });
  await expect.poll(async () => await (await api.get(`/${BUCKET}/a.txt`)).text(), { timeout: 60_000 }).toBe(BODY);
  await api.dispose();

  // The proposal of the re-encrypt job may be up: leave it for later.
  const later = page.getByRole('button', { name: 'Later' });
  if (await later.isVisible().catch(() => false)) await later.click();

  await page.getByRole('button', { name: 'Change Encryption…' }).click();
  const off = page.getByRole('dialog', { name: `Change Encryption of ${BUCKET}` });
  await off.locator('label.kit-row').filter({ has: page.getByRole('radio', { name: /Off for This Bucket/ }) }).click();
  await off.getByRole('button', { name: 'Review' }).click();
  const downgrade = page.waitForRequest((r) => r.method() === 'PUT' && new URL(r.url()).pathname === '/_/api/admin/config/section/storage');
  await page.getByRole('dialog', { name: `Review the Encryption of ${BUCKET}` }).getByRole('button', { name: 'Apply Encryption' }).click();
  expect((await downgrade).headers()['x-dgp-confirm-encryption-downgrade']).toBe(BUCKET);
  await expect.poll(async () => (await policy(baseURL))?.encryption?.mode, { timeout: 30_000 }).toBe('none');
  expect(errors).toEqual([]);
});
