/**
 * UX hunt r14, in a real browser: the classic Audit log filter fills its column on a phone and shows its whole
 * placeholder (R14-3), the classic filter button says that it filters the folder (R14-2), an upload into a new
 * folder shows while it runs, not an empty state (R14-1), and a Config only restore says what it did and ends in
 * one action in both interfaces (R13-7).
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R14_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

for (const width of [390, 320]) {
  test(`classic Audit log: the filter fills the column and its placeholder is not cut, at ${width}px`, async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    await page.setViewportSize({ width, height: 844 });
    await page.goto('/_/admin/diagnostics/audit?ui=classic');
    const input = page.getByRole('textbox', { name: 'Filter audit entries' });
    await expect(input).toBeVisible({ timeout: 30_000 });
    const facts = await input.evaluate((el) => {
      const field = el as HTMLInputElement;
      const box = (field.closest('.ant-input-affix-wrapper') ?? field).getBoundingClientRect();
      const ctx = document.createElement('canvas').getContext('2d')!;
      ctx.font = getComputedStyle(field).font;
      return { wrapper: box.width, right: box.right, view: document.documentElement.clientWidth, inner: field.clientWidth, text: ctx.measureText(field.placeholder).width };
    });
    await shot(page, `classic-audit-filter-${width}`);
    // The column is the viewport less the page gutter on both sides.
    expect(facts.wrapper, JSON.stringify(facts)).toBeGreaterThanOrEqual(facts.view - 70);
    expect(facts.right, JSON.stringify(facts)).toBeLessThanOrEqual(facts.view);
    expect(facts.text, JSON.stringify(facts)).toBeLessThanOrEqual(facts.inner);
  });
}

test('classic Objects: the top bar button says that it filters the folder', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 800 });
  const bucket = `r14-${Date.now().toString(36)}`;
  expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
  await page.goto(`/_/browse/${bucket}/?ui=classic`);
  const button = page.getByRole('button', { name: 'Filter this folder' });
  await expect(button).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole('button', { name: /search/i })).toHaveCount(0);
  await button.click();
  await expect(page.getByPlaceholder('Filter this folder')).toBeVisible();
  await shot(page, 'classic-filter-button');
});

test('next Objects: a new folder with an upload running does not say that nothing is stored', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'next');
  await page.setViewportSize({ width: 1280, height: 800 });
  const bucket = `r14u-${Date.now().toString(36)}`;
  expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
  // The upload holds for 4 s, as a large file does.
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  await page.route(new RegExp(`/${bucket}/new/big\\.bin`), async (route) => {
    if (route.request().method() === 'PUT') await held;
    await route.continue();
  });
  await page.goto(`/_/browse/${bucket}/new/?ui=next`);
  await expect(page.getByText('Nothing Is Stored Here')).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Upload…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Upload Files' });
  await dialog.locator('input[type=file]:not([webkitdirectory])').setInputFiles({ name: 'big.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(200_000, 7) });
  await expect(dialog.getByText('1 file ready to upload')).toBeVisible();
  await dialog.getByRole('button', { name: /^Upload \d/ }).click();
  await expect(page.getByText('Uploading 1 File Here')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('Nothing Is Stored Here')).toHaveCount(0);
  await shot(page, 'next-upload-new-folder');
  release();
  await expect(page.getByText('big.bin').first()).toBeVisible({ timeout: 30_000 });
});

/** The zip of the running config, as the Download Backup button makes it. */
async function backupZip(page: Page) {
  const res = await page.context().request.get('/_/api/admin/backup');
  expect(res.ok()).toBe(true);
  return { name: 'dgp-backup-r14.zip', mimeType: 'application/zip', buffer: await res.body() };
}

const CONFIG_ONLY_SENTENCE = /The config, backends, bucket policies and secrets of the backup are restored, and the users, groups, OIDC providers and admin password stay as they were\./;

test.describe('a Config only restore', () => {
  test.use({ viewport: { width: 1280, height: 900 } });

  test('next: says what it restored and kept, and ends in one button', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.goto('/_/admin/system?ui=next');
    await expect(page.getByRole('button', { name: 'Restore Backup…' })).toBeVisible({ timeout: 30_000 });
    await page.locator('input[type=file]').last().setInputFiles(await backupZip(page));
    const dialog = page.getByRole('dialog', { name: 'Restore Backup' });
    await dialog.getByText('Config only', { exact: true }).click();
    await dialog.getByRole('button', { name: 'Restore Backup' }).click();
    const done = page.getByRole('dialog', { name: 'Backup Restored' });
    await expect(done).toBeVisible({ timeout: 60_000 });
    await expect(done).toContainText(CONFIG_ONLY_SENTENCE);
    await expect(done).not.toContainText(/\b0 users|imported|deleted/);
    await shot(page, 'next-restored');
    const names = (await done.getByRole('button').allTextContents()).map((t) => t.trim()).filter(Boolean);
    expect(names, 'one clear action').toEqual(['Reload']);
  });

  test('classic: says what it restored and kept, and ends in one button', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    await page.goto('/_/admin/system?ui=classic');
    const zip = await backupZip(page);
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: /Restore backup/i }).click()]);
    await chooser.setFiles(zip);
    const ask = page.locator('.ant-modal').last();
    await ask.getByRole('radio', { name: /Config only/ }).check();
    await ask.getByRole('button', { name: /^Restore$/ }).click();
    const done = page.locator('.ant-modal-confirm').last();
    await expect(done).toBeVisible({ timeout: 60_000 });
    await expect(done).toContainText(CONFIG_ONLY_SENTENCE);
    await expect(done).not.toContainText(/\b0 users|imported|deleted/);
    await shot(page, 'classic-restored');
    const names = (await done.getByRole('button').allTextContents()).map((t) => t.trim()).filter(Boolean);
    expect(names, 'one clear action').toEqual(['Reload']);
  });
});
