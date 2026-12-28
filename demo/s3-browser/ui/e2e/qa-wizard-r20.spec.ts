/**
 * UX round 20: a setup wizard re-run on a configured proxy changes only what it asks for (R20-5).
 * The listen address and every other setting stay; the Review step lists only the changes; Copy
 * YAML copies the text that shows (the secret keys masked).
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect, type Page, proxy } from './fixtures';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SHOTS = process.env.WIZARD_SHOTS;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');
test.use({ permissions: ['clipboard-read', 'clipboard-write'], viewport: { width: 1440, height: 1000 } });

async function signIn(page: Page, ui: 'classic' | 'next') {
  await page.goto('/_/browse');
  await page.evaluate(() => localStorage.setItem('dg-ui', 'classic'));
  await page.reload();
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
}

async function sections(page: Page): Promise<Record<string, unknown>> {
  const out: Record<string, unknown> = {};
  for (const name of ['access', 'admission', 'advanced', 'storage']) {
    const resp = await page.request.get(`/_/api/admin/config/section/${name}`);
    expect(resp.ok()).toBe(true);
    out[name] = await resp.json();
  }
  return out;
}

for (const ui of ['classic', 'next'] as const) {
  test(`${ui} interface: a wizard re-run keeps the listen address and every other setting (R20-5)`, async ({ page }) => {
    await signIn(page, ui);
    const before = await sections(page);
    expect(JSON.stringify(before.advanced)).toContain('listen_addr');
    const bucket = `wiz.${ui}.${Date.now().toString(36)}`;
    const label = (classic: string, next: string) => (ui === 'next' ? next : classic);

    await page.goto('/_/admin/setup');
    await page.getByRole('button', { name: /start over anyway/i }).click({ timeout: 30_000 });
    const next = page.getByRole('button', { name: /^(arrow-right )?Next$/ });
    await next.click();
    await expect(page.getByLabel(label('Data directory', 'Data Directory'), { exact: true })).toHaveValue(proxy.dataDir);
    await next.click();
    // The same admin keys: the wizard asks for them, and the other specs of this proxy sign with them.
    await page.getByLabel(label('Access key ID', 'Access Key ID'), { exact: true }).fill(ACCESS_KEY);
    await page.getByLabel(label('Secret access key', 'Secret Access Key'), { exact: true }).fill(SECRET_KEY);
    await page.getByLabel(label('Confirm secret access key', 'Confirm Secret Access Key'), { exact: true }).fill(SECRET_KEY);
    await next.click();
    await page.getByText('Yes, set up one public bucket now', { exact: true }).click();
    await page.getByLabel(label('Bucket name', 'Bucket Name'), { exact: true }).fill(bucket);
    await next.click();

    // The Review step lists each change from the server's dry run, and nothing else.
    await expect(page.getByText(`Anyone can read the bucket “${bucket}”.`)).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('Another setting.')).toHaveCount(0);
    await expect(page.getByText(/admin access key/)).toHaveCount(0);
    await page.getByRole('button', { name: /^(copy )?Copy( YAML)?$/ }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toContain('********');
    expect(await page.evaluate(() => navigator.clipboard.readText())).not.toContain(SECRET_KEY);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/wizard-review-${ui}.png`, fullPage: true });

    await page.getByRole('button', { name: /save and start/i }).click();
    // A public bucket gives requests with no key more access: the confirm host asks for the tick that names it.
    const host = page.getByRole('dialog').or(page.getByRole('alertdialog'));
    const effect = `Anyone who can reach this proxy can read and list every object in bucket ${bucket}. No key is needed`;
    const apply = host.getByRole('button', { name: /^Apply( Change)?$/ });
    await expect(apply).toBeDisabled({ timeout: 30_000 });
    await host.getByText(effect, { exact: false }).click();
    await apply.click();
    await expect(page.getByRole('button', { name: /save and start/i })).toHaveCount(0, { timeout: 30_000 });
    const after = await sections(page);
    expect(after.access).toEqual(before.access);
    expect(after.admission).toEqual(before.admission);
    expect(after.advanced).toEqual(before.advanced);
    const { buckets: afterBuckets, ...afterStorage } = after.storage as { buckets?: Record<string, unknown> };
    const { buckets: beforeBuckets, ...beforeStorage } = before.storage as { buckets?: Record<string, unknown> };
    expect(afterStorage).toEqual(beforeStorage);
    expect(afterBuckets).toEqual({ ...beforeBuckets, [bucket]: { public: true } });
  });
}
