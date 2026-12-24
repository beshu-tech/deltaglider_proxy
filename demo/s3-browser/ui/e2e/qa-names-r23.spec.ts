/**
 * QA pass, hidden controls in names and the classic fixes of UX hunt r23, against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * The classic Delete confirm, Details header, Preview title and Share dialog show a hidden control of a name as a mark and have a name;
 * a session with no S3 keys says so in both UIs with no Retry; Copy puts the raw value on the clipboard; a filter clear icon is 24 px; a name that exists shows one field error.
 * Nightly; it skips itself without QA_REGRESSION=1. SHOTS=<dir> saves a screenshot of each check.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';
import { violations } from './axeHelpers';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
const SHOTS = process.env.SHOTS;
const MARK = '⟨U+202E⟩';
const NO_KEYS = 'This session holds no S3 keys. Sign in with an access key to list or open objects.';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000, viewport: { width: 1400, height: 900 }, permissions: ['clipboard-read', 'clipboard-write'] });

type Ui = 'next' | 'classic';

async function signIn(page: Page, ui: Ui, url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
}

const s3 = () => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });

/** No bidi or invisible control is left in what the page shows or in its tooltips. */
const leftover = (page: Page) =>
  page.evaluate(() => {
    // eslint-disable-next-line no-misleading-character-class
    const re = /[\u202a-\u202e\u2066-\u2069\u200b\u200e\u200f\u2800\u3164\u034f]/;
    const bad: string[] = [];
    if (re.test(document.body.innerText)) bad.push('innerText');
    for (const el of document.querySelectorAll('[title],[aria-label],[alt]')) {
      for (const a of ['title', 'aria-label', 'alt']) if (re.test(el.getAttribute(a) ?? '')) bad.push(`${el.tagName}[${a}]`);
    }
    return bad;
  });

test('classic: Details, Delete confirm and Preview show the mark of a name, and the Share dialog has a name', async ({ page }) => {
  const bucket = `bidi-r23-${RUN}`;
  await s3().send(new CreateBucketCommand({ Bucket: bucket }));
  await s3().send(new PutObjectCommand({ Bucket: bucket, Key: 'rtl/report \u202eexe.txt\u202c.txt', Body: 'hello' }));
  await signIn(page, 'classic', `/_/browse/${bucket}/rtl/`);
  const shown = `report ${MARK}exe.txt⟨U+202C⟩.txt`;
  const row = page.getByText(shown).first();
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.click();
  await expect(page.locator('.dg-inspector-title')).toHaveText(shown);
  await expect(page.locator('.dg-inspector-key')).toContainText(`rtl/${shown}`);
  await shot(page, 'r23-2-classic-details');
  // Preview title.
  await page.getByRole('button', { name: /Preview$/ }).click();
  await expect(page.locator('.ant-modal-title')).toHaveText(shown);
  await shot(page, 'r23-2-classic-preview');
  await page.keyboard.press('Escape');
  // Delete confirm.
  await page.getByRole('button', { name: /Delete object/ }).click();
  await expect(page.getByText(`Delete "rtl/${shown}"? This cannot be undone.`)).toBeVisible();
  await shot(page, 'r23-2-classic-delete');
  expect(await leftover(page)).toEqual([]);
  await page.getByRole('button', { name: 'Cancel' }).click();
  // Share dialog: a name, and no serious axe violation.
  await page.getByRole('button', { name: 'Share link' }).click();
  const dialog = page.getByRole('dialog', { name: 'Share link' });
  await expect(dialog).toBeVisible();
  await shot(page, 'r23-4-classic-share');
  expect(await violations(page, 'classic Share dialog')).toEqual([]);
  // Copy puts the raw link on the clipboard, never the marked text.
  await page.getByRole('radio', { name: '7 days' }).click();
  await page.getByRole('button', { name: 'Create link' }).click();
  await expect(page.getByText('Signed link ready')).toBeVisible();
  await page.getByRole('button', { name: /Copy link/ }).click();
  const link = await page.evaluate(() => navigator.clipboard.readText());
  expect(link).toContain('X-Amz-Signature');
  expect(link).not.toContain('⟨U+');
});

test('next: Copy Path copies the raw path of a name with a hidden control', async ({ page }) => {
  const bucket = `copy-r23-${RUN}`;
  await s3().send(new CreateBucketCommand({ Bucket: bucket }));
  await s3().send(new PutObjectCommand({ Bucket: bucket, Key: 'rtl/report \u202eexe.txt\u202c.txt', Body: 'hello' }));
  await signIn(page, 'next', `/_/browse/${bucket}/rtl/`);
  await page.getByText(`report ${MARK}exe.txt⟨U+202C⟩.txt`).first().click();
  await expect(page.getByText(`rtl/report ${MARK}exe.txt⟨U+202C⟩.txt`).first()).toBeVisible();
  await page.getByRole('button', { name: 'Copy Path' }).first().click();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe('rtl/report \u202eexe.txt\u202c.txt');
});

test('classic: a selected row has no contrast violation, and a filter clear icon is 24 px', async ({ page }) => {
  const bucket = `axe-r23-${RUN}`;
  await s3().send(new CreateBucketCommand({ Bucket: bucket }));
  await s3().send(new PutObjectCommand({ Bucket: bucket, Key: 'a.txt', Body: 'x' }));
  await signIn(page, 'classic', `/_/browse/${bucket}/`);
  await page.getByText('a.txt').first().click();
  await expect(page.locator('.dg-inspector-title')).toBeVisible();
  await shot(page, 'r23-5-classic-selected');
  const found = (await violations(page, 'classic selected row')).filter((v) => v.includes('color-contrast'));
  expect(found).toEqual([]);
  await page.goto('/_/admin/storage/buckets?ui=classic');
  const filter = page.getByRole('textbox', { name: 'Filter buckets' });
  await filter.fill('a');
  const clear = page.locator('.ant-input-clear-icon').first();
  await expect(clear).toBeVisible();
  const box = await clear.boundingBox();
  expect(box!.width).toBeGreaterThanOrEqual(24);
  expect(box!.height).toBeGreaterThanOrEqual(24);
  await shot(page, 'r23-12-classic-clear');
  expect((await violations(page, 'classic filter')).filter((v) => v.includes('target-size'))).toEqual([]);
});

for (const ui of ['next', 'classic'] as const) {
  test(`${ui}: the sidebar of a session with no S3 keys says the one sentence and offers no Retry`, async ({ page }) => {
    const bucket = `nokeys-r23-${ui}-${RUN}`;
    await s3().send(new CreateBucketCommand({ Bucket: bucket }));
    await s3().send(new PutObjectCommand({ Bucket: bucket, Key: 'a.txt', Body: 'x' }));
    await signIn(page, ui, `/_/browse/${bucket}/`);
    await expect(page.getByText('a.txt').first()).toBeVisible({ timeout: 30_000 });
    expect((await page.request.delete('/_/api/admin/session/s3-credentials')).status()).toBeLessThan(300);
    await page.goto(`/_/browse/${bucket}/`);
    await expect(page.getByText(NO_KEYS).first()).toBeVisible({ timeout: 30_000 });
    await shot(page, `r23-1-${ui}`);
    const body = page.locator('body');
    await expect(body).not.toContainText(/NoS3Keys|storage backend may be unavailable/);
    await expect(page.getByRole('button', { name: 'Retry' })).toHaveCount(0);
  });
}

test('classic: a user name that exists shows one error on the field, and it goes when the name changes', async ({ page }) => {
  await page.route('**/_/api/admin/users', (route) => {
    if (route.request().method() === 'POST') return route.fulfill({ status: 409, json: { error: 'conflict', message: 'A user with this name exists.' } });
    return route.fulfill({ json: [{ id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], auth_source: 'local', version: 'v1' }] });
  });
  await signIn(page, 'classic', '/_/admin/access/users');
  await page.getByTestId('md-new-users').click();
  const name = page.getByRole('textbox', { name: 'Name' });
  await name.fill('dana');
  await page.getByRole('button', { name: 'Create user' }).click();
  await expect(page.getByTestId('field-error')).toHaveText('A user with this name exists');
  await expect(page.getByText('Details', { exact: true })).toHaveCount(0);
  await shot(page, 'r23-7-classic-dup');
  await name.fill('dana2');
  await expect(page.getByText(/A user with this name exists/)).toHaveCount(0);
  await name.fill('a/b');
  await page.getByRole('button', { name: 'Create user' }).click();
  await expect(page.getByText(/A user with this name exists/)).toHaveCount(0);
  await shot(page, 'r23-7-classic-slash');
});
