/**
 * QA pass, r24 keygate F7, in both interfaces, against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * Nightly; it skips itself without QA_REGRESSION=1.
 *
 * A restore that only turns encryption off for a bucket asks in the shared confirm dialog: Cancel restores
 * nothing and says why, a tick and Apply restores the backup.
 */
import { join } from 'node:path';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';
import { test, expect, type Locator, type Page, proxy, lazy } from './fixtures';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SHOTS = process.env.KEYGATE_SHOTS ?? '';
const NOT_CONFIRMED = 'Nothing was restored. The backup turns encryption off for new objects, and the change was not confirmed.';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000, viewport: { width: 1280, height: 900 } });

const s3 = lazy(() => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } }));

type Ui = 'classic' | 'next';

async function signIn(page: Page, ui: Ui) {
  await page.goto(`/_/admin/system?ui=${ui}`);
  if (ui === 'next') {
    await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign In' }).click();
  } else {
    await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign in' }).click();
  }
  await expect(page.getByRole('navigation').first()).toBeVisible({ timeout: 30_000 });
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: join(SHOTS, `${name}.png`) });
}

/** The ask is the top dialog: the centre of its Cancel button hits the ask, not the dialog under it. */
async function isOnTop(page: Page, ask: Locator) {
  const cancel = ask.getByRole('button', { name: 'Cancel' });
  await expect
    .poll(async () => {
      const box = await cancel.boundingBox();
      if (!box) return false;
      return page.evaluate(({ x, y }) => document.elementFromPoint(x, y)?.closest('button')?.textContent?.trim() === 'Cancel' && !!document.elementFromPoint(x, y)?.closest('[role="dialog"], [role="alertdialog"]')?.textContent?.includes('without encryption'), { x: box.x + box.width / 2, y: box.y + box.height / 2 });
    })
    .toBe(true);
}

async function patchStorage(page: Page, data: unknown, headers: Record<string, string> = {}) {
  const res = await page.request.put('/_/api/admin/config/section/storage', { data, headers });
  expect(res.status(), await res.text()).toBeLessThan(300);
}

const modeOf = async (page: Page, bucket: string): Promise<unknown> => {
  const list = (await (await page.request.get('/_/api/admin/buckets')).json()) as { buckets: { name: string; effective_encryption: { mode?: unknown } }[] };
  return list.buckets.find((b) => b.name === bucket)?.effective_encryption.mode;
};

/** A backup with encryption off for `bucket`, then the live config turns it on again: the restore is a downgrade only. */
async function downgradeBackup(page: Page, bucket: string, key: string) {
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  const on = { buckets: { [bucket]: { encryption: { mode: 'aes256-gcm-proxy', key, key_id: `${bucket}-k` } } } };
  await patchStorage(page, on);
  // The admin API keeps the active key as the legacy key, so no key leaves.
  await patchStorage(page, { buckets: { [bucket]: { encryption: { mode: 'none' } } } }, { 'X-DGP-Confirm-Encryption-Downgrade': bucket });
  const res = await page.request.get('/_/api/admin/backup');
  expect(res.ok()).toBe(true);
  const zip = { name: `${bucket}.zip`, mimeType: 'application/zip', buffer: await res.body() };
  await patchStorage(page, { buckets: { [bucket]: { encryption: { mode: 'aes256-gcm-proxy', key, key_id: `${bucket}-k`, legacy_key: null, legacy_key_id: null } } } });
  expect(await modeOf(page, bucket)).toBe('aes256-gcm-proxy');
  return zip;
}

async function startRestore(page: Page, ui: Ui, zip: { name: string; mimeType: string; buffer: Buffer }) {
  await page.goto(`/_/admin/system?ui=${ui}`);
  if (ui === 'next') {
    await expect(page.getByRole('button', { name: 'Restore Backup…' })).toBeVisible({ timeout: 30_000 });
    await page.locator('input[type=file]').last().setInputFiles(zip);
    const dialog = page.getByRole('dialog', { name: 'Restore Backup' });
    await dialog.getByText('Config only', { exact: true }).click();
    await dialog.getByRole('button', { name: 'Restore Backup' }).click();
    return page.getByRole('alertdialog', { name: 'Apply the Change?' });
  }
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: /Restore backup/i }).click()]);
  await chooser.setFiles(zip);
  await page.locator('.ant-modal').last().getByRole('button', { name: /^Restore/ }).click();
  return page.getByRole('dialog', { name: 'Encryption turns off' });
}

for (const ui of ['classic', 'next'] as const) {
  test(`${ui}: a restore that turns encryption off asks first; Cancel restores nothing, a tick and Apply restores`, async ({ page }) => {
    await signIn(page, ui);
    const bucket = `kg-${ui}-${Date.now().toString(36)}`;
    const zip = await downgradeBackup(page, bucket, (ui === 'next' ? 'b2' : 'a1').repeat(32));

    const ask = await startRestore(page, ui, zip);
    await expect(ask).toBeVisible({ timeout: 30_000 });
    await expect(ask).toContainText(bucket);
    await isOnTop(page, ask);
    await shot(page, `keygate-${ui}-ask`);
    await ask.getByRole('button', { name: 'Cancel' }).click();
    await expect(ask).toBeHidden();
    await expect(page.getByText(NOT_CONFIRMED).first()).toBeVisible();
    await shot(page, `keygate-${ui}-cancelled`);
    expect(await modeOf(page, bucket)).toBe('aes256-gcm-proxy');

    const again = await startRestore(page, ui, zip);
    await expect(again).toBeVisible({ timeout: 30_000 });
    const apply = again.getByRole('button', { name: /^Apply/ });
    await expect(apply).toBeDisabled();
    // The label is the click target: the kit hides the input under it.
    await again.getByText(new RegExp(`bucket ${bucket}`)).first().click();
    await expect(apply).toBeEnabled();
    await apply.click();
    await expect(again).toBeHidden();
    await expect.poll(() => modeOf(page, bucket), { timeout: 30_000 }).toBe('none');
    await shot(page, `keygate-${ui}-restored`);
  });
}
