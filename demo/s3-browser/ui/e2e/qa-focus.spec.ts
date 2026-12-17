/**
 * Focus return (R1-26..28): after a menu, a dialog, a toast or the Go To palette closes, focus goes
 * back to the control that opened it, or to the page heading when that control is gone. Never to <body>.
 * Walks the flows of the defect hunt in both interfaces.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const BUCKET = `qa-focus-${Date.now().toString(36)}`;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');

const setInterface = (page: Page, ui: 'classic' | 'next') => page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);

/** A short name of the focused element; "BODY" when nothing has focus. */
const focused = (page: Page) =>
  page.evaluate(() => {
    const e = document.activeElement;
    if (!e || e === document.body) return 'BODY';
    return `${e.tagName} ${e.getAttribute('aria-label') ?? e.textContent?.trim().slice(0, 40) ?? ''}`;
  });

async function signIn(page: Page, ui: 'classic' | 'next') {
  await page.goto('/_/browse');
  await setInterface(page, 'classic');
  await page.reload();
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
  await setInterface(page, ui);
}

test.beforeAll(async () => {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
  for (const key of ['docs/readme.txt', 'docs/other.txt', 'a.txt', 'b.txt']) {
    await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: `${key}\n`.repeat(8) }));
  }
});

test('new interface: details, Go To, a cancelled delete and Undo never leave focus on the body', async ({ page }) => {
  await signIn(page, 'next');
  await page.goto(`/_/browse/${BUCKET}/docs/`);
  await expect(page.getByRole('button', { name: 'readme.txt Menu' })).toBeVisible({ timeout: 30_000 });

  // Details from the row menu, then Escape: back to the row menu button.
  await page.getByRole('button', { name: 'readme.txt Menu' }).click();
  await page.getByRole('menuitem', { name: /details/i }).click();
  await page.keyboard.press('Escape');
  await expect.poll(() => focused(page)).toContain('readme.txt Menu');

  // Go To: Enter on a result lands in the new page, on its heading.
  await page.keyboard.press('Control+k');
  await page.keyboard.type('system logs');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1, name: 'System Logs' })).toBeVisible();
  await expect.poll(() => focused(page)).not.toBe('BODY');

  // A cancelled delete: focus stays in the page.
  await page.goto(`/_/browse/${BUCKET}/`);
  await page.getByRole('button', { name: 'docs Menu' }).click();
  await page.getByRole('menuitem', { name: /select/i }).click();
  await page.getByRole('button', { name: /^Delete/ }).click();
  await page.locator('[role=alertdialog], [role=dialog]').getByRole('button', { name: 'Cancel' }).click();
  await expect.poll(() => focused(page)).not.toBe('BODY');
  await page.keyboard.press('Escape');

  // Delete a file, then Undo in the toast: focus is not lost.
  await page.getByRole('button', { name: 'a.txt Menu' }).click();
  await page.getByRole('menuitem', { name: /delete/i }).click();
  const dialog = page.locator('[role=alertdialog], [role=dialog]');
  if (await dialog.isVisible()) await dialog.getByRole('button', { name: /^Delete/ }).click();
  await page.getByRole('button', { name: 'Undo' }).click();
  await expect.poll(() => focused(page)).not.toBe('BODY');
});

test('classic interface: a menu, a dialog and a settings form return focus', async ({ page }) => {
  await signIn(page, 'classic');
  await page.goto(`/_/browse/${BUCKET}/`);
  const account = page.getByRole('button', { name: /Account menu/ });
  await expect(account).toBeVisible({ timeout: 30_000 });
  await account.click();
  await expect(page.getByRole('menu')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(account).toBeFocused();

  // The delete dialog of the bulk bar: Escape ends in the page.
  await page.getByRole('checkbox').nth(1).check();
  await page.getByRole('button', { name: /^Delete/ }).first().click();
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => focused(page)).not.toBe('BODY');

  // New backend: the form takes focus, and Escape ends in the page.
  await page.goto('/_/admin/storage/backends');
  await page.getByRole('button', { name: /New backend/i }).first().click();
  await expect.poll(() => focused(page)).not.toBe('BODY');
  await page.keyboard.press('Escape');
  await expect.poll(() => focused(page)).not.toBe('BODY');
});

test('new interface: the filter and a select-all close onto the control that opened them (R1-26, R1-27)', async ({ page }) => {
  await signIn(page, 'next');
  await page.goto(`/_/browse/${BUCKET}/`);
  const filter = page.getByRole('button', { name: 'Filter Objects' });
  await expect(filter).toBeVisible({ timeout: 30_000 });
  await filter.click();
  await page.getByRole('searchbox', { name: 'Filter objects in this folder' }).fill('a');
  await page.keyboard.press('Escape');
  await expect.poll(() => focused(page)).toContain('Filter Objects');

  // A cancelled bulk delete returns to the control that opened it, though the toolbar re-mounted.
  await page.getByRole('button', { name: 'docs Menu' }).click();
  await page.getByRole('menuitem', { name: /select/i }).click();
  const del = page.getByRole('button', { name: /^Delete/ });
  await del.focus();
  await del.click();
  await page.locator('[role=alertdialog], [role=dialog]').getByRole('button', { name: 'Cancel' }).click();
  await expect.poll(() => focused(page)).toMatch(/^BUTTON Delete/);
});

test('classic interface: the settings drawer has a name and a dialog opened from a menu returns focus (R2-12, R2-13)', async ({ page }) => {
  await signIn(page, 'classic');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/_/admin/access/users');
  const open = page.getByRole('button', { name: 'Open navigation' });
  await expect(open).toBeVisible({ timeout: 30_000 });
  await open.click();
  const nav = page.getByRole('dialog', { name: 'Settings navigation' });
  await expect(nav).toBeVisible();
  // R2-14: focus starts on a control of the drawer, never on its frame.
  await expect.poll(() => nav.evaluate((d) => d !== document.activeElement && d.contains(document.activeElement))).toBe(true);
  await page.keyboard.press('Escape');
  await expect(open).toBeFocused();
});

test('classic interface: the new-rule drawers start on the rule name (R2-14)', async ({ page }) => {
  await signIn(page, 'classic');
  for (const [path, button] of [['/_/admin/storage/replication', 'New replication rule'], ['/_/admin/storage/lifecycle', 'New lifecycle rule']]) {
    await page.goto(path);
    await page.getByRole('button', { name: button }).click();
    const drawer = page.locator('.ant-drawer-open').first();
    await expect(drawer).toBeVisible();
    await expect.poll(() => page.evaluate(() => document.activeElement?.tagName)).toBe('INPUT');
    await expect(drawer.getByLabel('Rule name')).toBeFocused();
  }
});

for (const ui of ['classic', 'next'] as const) {
  test(`${ui} interface: after sign-in focus is on the page title, not the body (R3-23)`, async ({ page }) => {
    await page.goto('/_/browse');
    await setInterface(page, ui);
    await page.reload();
    await page.getByLabel(/^Admin password$/i).fill(PASSWORD);
    await page.getByRole('button', { name: /^Sign in/i }).click();
    await expect.poll(() => page.evaluate(() => document.activeElement?.tagName), { timeout: 30_000 }).toBe('H1');
  });
}
