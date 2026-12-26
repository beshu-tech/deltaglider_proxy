/**
 * QA pass, r27 R27-3 and r28 R28-1, in both interfaces, against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * Nightly; it skips itself without QA_REGRESSION=1. SHOTS=<dir> saves a screenshot of each check.
 *
 * At 360 × 640 a dialog taller than the window keeps its buttons in view (no scroll needed): the shared confirm host
 * (the restore tick dialog) in both interfaces, the restore dialog itself, and the classic dialogs whose buttons are in the footer.
 */
import { join } from 'node:path';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';
import { test, expect, type Locator, type Page, proxy, lazy } from './fixtures';
import { settled } from './dialogs';

const PASSWORD = 'testpass';
const SHOTS = process.env.SHOTS ?? '';
const VIEW = { width: 360, height: 640 };

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000, viewport: VIEW });

const s3 = lazy(
  () =>
    new S3Client({
      endpoint: proxy.url,
      region: 'us-east-1',
      forcePathStyle: true,
      credentials: { accessKeyId: process.env.QA_ACCESS_KEY ?? 'qa-admin-key', secretAccessKey: process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789' },
    }),
);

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
  await expect(page.getByRole('main').or(page.getByRole('navigation')).first()).toBeVisible({ timeout: 30_000 });
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: join(SHOTS, `${name}.png`) });
}

async function patchStorage(page: Page, data: unknown, headers: Record<string, string> = {}) {
  const res = await page.request.put('/_/api/admin/config/section/storage', { data, headers });
  expect(res.status(), await res.text()).toBeLessThan(300);
}

/** A backup with encryption off for several buckets with long names, then the live config turns it on again: the restore is a downgrade only, with one tick each. */
async function downgradeBackup(page: Page, ui: Ui) {
  const run = Date.now().toString(36);
  const buckets = Array.from({ length: 6 }, (_, i) => `footer-${ui}-${i}-${'x'.repeat(30)}-${run}`.slice(0, 63));
  const keyOf = (i: number) => (ui === 'next' ? 'c3' : 'd4').repeat(31) + String(10 + i);
  const on = (legacy: boolean) =>
    Object.fromEntries(
      buckets.map((b, i) => [b, { encryption: { mode: 'aes256-gcm-proxy', key: keyOf(i), key_id: `${ui}-${i}-${run}-k`, ...(legacy ? { legacy_key: null, legacy_key_id: null } : {}) } }]),
    );
  for (const b of buckets) await s3.send(new CreateBucketCommand({ Bucket: b }));
  await patchStorage(page, { buckets: on(false) });
  await patchStorage(page, { buckets: Object.fromEntries(buckets.map((b) => [b, { encryption: { mode: 'none' } }])) }, { 'X-DGP-Confirm-Encryption-Downgrade': buckets.join(',') });
  const res = await page.request.get('/_/api/admin/backup');
  expect(res.ok()).toBe(true);
  const zip = { name: `${ui}.zip`, mimeType: 'application/zip', buffer: await res.body() };
  await patchStorage(page, { buckets: on(true) });
  return zip;
}

/** The dialog is taller than the window: something in it, or around it, scrolls. */
async function scrolls(dialog: Locator): Promise<boolean> {
  return dialog.evaluate((el) => {
    const scrollable = (e: Element) => {
      const o = getComputedStyle(e).overflowY;
      return (o === 'auto' || o === 'scroll') && e.scrollHeight > e.clientHeight + 1;
    };
    const around: Element[] = [];
    for (let e: Element | null = el; e; e = e.parentElement) around.push(e);
    return around.some(scrollable) || [...el.querySelectorAll('*')].some(scrollable);
  });
}

/** Each named button lies inside the window and receives a click at its centre (nothing covers it), with nothing scrolled. */
async function buttonsInView(page: Page, dialog: Locator, names: (string | RegExp)[], what: string) {
  await settled(page);
  for (const name of names) {
    const button = dialog.getByRole('button', { name });
    await expect(button, `${what}: ${String(name)} exists`).toBeVisible();
    const box = (await button.boundingBox())!;
    expect(box.y, `${what}: ${String(name)} starts inside the window`).toBeGreaterThanOrEqual(0);
    expect(box.y + box.height, `${what}: ${String(name)} ends inside the window`).toBeLessThanOrEqual(VIEW.height);
    const hit = await button.evaluate((el, p) => el.contains(document.elementFromPoint(p.x, p.y)), { x: box.x + box.width / 2, y: box.y + box.height / 2 });
    expect(hit, `${what}: ${String(name)} is not covered`).toBe(true);
  }
}

async function startRestore(page: Page, ui: Ui, zip: { name: string; mimeType: string; buffer: Buffer }) {
  await page.goto(`/_/admin/system?ui=${ui}`);
  if (ui === 'next') {
    await expect(page.getByRole('button', { name: 'Restore Backup…' })).toBeVisible({ timeout: 30_000 });
    await page.locator('input[type=file]').last().setInputFiles(zip);
    const dialog = page.getByRole('dialog', { name: 'Restore Backup' });
    await dialog.getByText('Config only', { exact: true }).click();
    await buttonsInView(page, dialog, ['Cancel', 'Restore Backup'], 'next: the restore dialog');
    await shot(page, 'r27-3-next-restore');
    await dialog.getByRole('button', { name: 'Restore Backup' }).click();
    return page.getByRole('alertdialog', { name: 'Apply the Change?' });
  }
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: /Restore backup/i }).click()]);
  await chooser.setFiles(zip);
  const restore = page.locator('.ant-modal').last();
  await buttonsInView(page, restore, [/^Cancel/, /^Restore/], 'classic: the restore dialog');
  await shot(page, 'r27-3-classic-restore');
  await restore.getByRole('button', { name: /^Restore/ }).click();
  return page.getByRole('dialog', { name: 'Encryption turns off' });
}

for (const ui of ['classic', 'next'] as const) {
  test(`${ui}: the restore tick dialog keeps Cancel and Apply in view at ${VIEW.width} × ${VIEW.height}`, async ({ page }) => {
    await signIn(page, ui);
    const zip = await downgradeBackup(page, ui);
    const ask = await startRestore(page, ui, zip);
    await expect(ask).toBeVisible({ timeout: 30_000 });
    const apply = ui === 'next' ? 'Apply Change' : /^Apply/;
    await buttonsInView(page, ask, ['Cancel', apply], `${ui}: the tick dialog`);
    await shot(page, `r27-3-${ui}-tick`);

    // The class is only proven by a dialog that is taller than the window.
    expect(await scrolls(ask), `${ui}: the dialog is taller than the window`).toBe(true);

    // The way through works from where it stands: tick, Apply.
    for (const box of await ask.getByRole('checkbox').all()) {
      // Focus scrolls the tick into view: the buttons must not cover it.
      await box.focus();
      await settled(page);
      const at = (await box.boundingBox())!;
      const covered = await box.evaluate((el, p) => {
        const hit = document.elementFromPoint(p.x, p.y);
        return !hit || !(el.closest('label, [role=checkbox], .ant-checkbox-wrapper')?.contains(hit) ?? false);
      }, { x: at.x + at.width / 2, y: at.y + at.height / 2 });
      expect(covered, `${ui}: a focused tick is not under the buttons`).toBe(false);
      await box.check({ force: true });
    }
    await expect(ask.getByRole('button', { name: apply })).toBeEnabled();
    await ask.getByRole('button', { name: 'Cancel' }).click();
    await expect(ask).toBeHidden();
  });
}

// R28-1: the classic dialogs that draw their own buttons keep them in the dialog footer.
const OWN_BUTTONS: { name: string; open: string; buttons: (string | RegExp)[] }[] = [
  { name: 'Import settings YAML', open: 'Import settings YAML', buttons: ['Close', 'Validate', 'Apply and Persist'] },
  { name: 'Export settings YAML', open: 'Export settings YAML', buttons: ['Close', /Copy to clipboard/] },
  { name: 'Import full IAM YAML', open: 'Import full IAM (YAML)', buttons: ['Close', 'Validate (dry run)', 'Apply IAM changes'] },
  { name: 'Export full IAM YAML', open: 'Export full IAM (YAML)', buttons: ['Close', /Download \.yaml/, /Copy to clipboard/] },
];

for (const member of OWN_BUTTONS) {
  test(`classic: ${member.name} keeps its buttons in view at ${VIEW.width} × ${VIEW.height}`, async ({ page }) => {
    await signIn(page, 'classic');
    await page.goto('/_/admin/system?ui=classic');
    await page.getByRole('button', { name: member.open }).click();
    const content = page.locator('.ant-modal-wrap:visible .ant-modal-container');
    await expect(content).toBeVisible();
    expect(await scrolls(content), `${member.name}: the dialog is taller than the window`).toBe(true);
    await buttonsInView(page, page.locator('.ant-modal-wrap:visible .ant-modal-footer'), member.buttons, `classic: ${member.name}`);
    await shot(page, `r28-1-classic-${member.name.replace(/\W+/g, '-')}`);
  });
}

test(`classic: the Share link dialog keeps Cancel and Create link in view at ${VIEW.width} × ${VIEW.height}`, async ({ page }) => {
  await signIn(page, 'classic');
  const bucket = `share-${Date.now().toString(36)}`;
  const name = `${'a-long-name-'.repeat(15)}.txt`;
  const key = `dir-one/${name}`;
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  await s3.send(new PutObjectCommand({ Bucket: bucket, Key: key, Body: 'hello' }));
  await page.goto(`/_/browse/${bucket}/dir-one/?ui=classic`);
  await page.getByText(name.slice(0, 24)).first().click({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Share link' }).click();
  const footer = page.locator('.ant-modal-wrap:visible .ant-modal-footer');
  await buttonsInView(page, footer, ['Cancel', 'Create link'], 'classic: the Share link dialog');
  await shot(page, 'r28-1-classic-share-choice');
  await footer.getByRole('button', { name: 'Create link' }).click();
  await buttonsInView(page, footer, [/Copy link/], 'classic: the Share link dialog (link ready)');
  await shot(page, 'r28-1-classic-share-ready');
});
