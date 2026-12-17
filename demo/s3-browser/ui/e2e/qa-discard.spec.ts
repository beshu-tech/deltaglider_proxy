/**
 * QA pass, the discard rule in both interfaces (R3-01..R3-06, R3-24, R3-25, R2-21), against a real proxy
 * (scripts/qa-e2e.sh, bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * A dialog, form page or wizard whose values differ from their start values asks "Discard your input?"
 * before any way out; it never asks when nothing changed.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

async function signInClassic(page: Page) {
  await page.goto('/_/browse');
  await page.evaluate(() => localStorage.setItem('dg-ui', 'classic'));
  await page.reload();
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
}

async function signInNext(page: Page) {
  await page.goto('/_/browse?ui=next');
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

const classicAsk = (page: Page) => page.locator('.ant-modal-confirm, .ant-modal-confirm-title').filter({ hasText: /Discard your|discard your/ });
const nextAsk = (page: Page) => page.getByRole('alertdialog', { name: 'Discard Your Input?' });
const focused = (page: Page) =>
  page.evaluate(() => {
    const e = document.activeElement;
    if (!e || e === document.body) return 'BODY';
    return `${e.tagName} ${e.getAttribute('aria-label') ?? e.textContent?.trim().slice(0, 40) ?? ''}`;
  });

test('classic: Create bucket opened and closed with nothing changed asks nothing (R3-04)', async ({ page }) => {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new CreateBucketCommand({ Bucket: `qa-discard-${Date.now().toString(36)}` })).catch(() => {});
  await signInClassic(page);
  for (const close of ['Escape', 'Cancel'] as const) {
    await page.getByRole('button', { name: /create bucket/i }).first().click();
    const dialog = page.getByRole('dialog', { name: 'Create bucket' });
    await expect(dialog).toBeVisible();
    // Tab onto the buttons and wait for the backend list: a focused button and late fields are no change.
    await page.waitForTimeout(800);
    await page.keyboard.press('Tab');
    if (close === 'Escape') await page.keyboard.press('Escape');
    else await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toBeHidden();
    await expect(classicAsk(page)).toHaveCount(0);
  }
});

test('classic: New backend and the admin password ask before the sidebar drops typed input (R3-05)', async ({ page }) => {
  await signInClassic(page);
  await page.goto('/_/admin/storage/backends');
  await page.getByRole('button', { name: /New backend/i }).first().click();
  await page.getByLabel('Backend name').fill('qa-hz');
  await page.getByRole('link', { name: 'Buckets' }).first().click();
  await expect(classicAsk(page).first()).toBeVisible();
  await page.getByRole('button', { name: /^(Stay|Keep editing)/ }).click();
  await expect(page.getByLabel('Backend name')).toHaveValue('qa-hz');

  await page.goto('/_/admin/access/credentials');
  await page.getByLabel('Current admin password').fill('typed');
  await page.getByRole('link', { name: 'Users' }).first().click();
  await expect(classicAsk(page).first()).toBeVisible();
});

test('classic: the first press on Create user with an empty name shows the error and focuses the field (R2-21)', async ({ page }) => {
  await signInClassic(page);
  await page.goto('/_/admin/access/users');
  await page.getByRole('button', { name: /New user/i }).first().click();
  const name = page.getByRole('textbox', { name: /^Name/ }).first();
  await name.click();
  await page.getByRole('button', { name: /^Create user/ }).click();
  await expect(page.getByText(/enter a (user )?name/i).first()).toBeVisible();
  await expect(name).toBeFocused();
});

test('classic: Duplicate, type, Cancel, Discard puts focus back on the Duplicate button (R3-25)', async ({ page }) => {
  await signInClassic(page);
  await page.goto('/_/admin/access/groups');
  await page.getByRole('button', { name: /New group/i }).first().click();
  await page.getByRole('textbox', { name: /^Name/ }).first().fill('qa-dup-src');
  await page.getByRole('button', { name: /^Create group/ }).click();
  const duplicate = page.getByRole('button', { name: /^Duplicate group qa-dup-src/ });
  await expect(duplicate).toBeVisible();
  await duplicate.click();
  const dialog = page.getByRole('dialog', { name: /Duplicate group/ });
  await dialog.getByRole('textbox').first().fill('qa-dup-copy');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('button', { name: 'Discard' }).click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => focused(page)).toContain('Duplicate group qa-dup-src');
});

test('classic: the session-expired dialog starts on its first field (R3-24)', async ({ page }) => {
  await signInClassic(page);
  await page.goto('/_/admin/access/groups');
  await page.getByRole('button', { name: /New group/i }).first().click();
  await page.getByRole('textbox', { name: /^Name/ }).first().fill('qa-expired');
  await page.context().clearCookies();
  await page.getByRole('button', { name: /^Create group/ }).click();
  const expired = page.getByRole('dialog', { name: /Your session expired/ });
  await expect(expired).toBeVisible();
  await expect(expired.getByLabel('Admin password')).toBeFocused();
});

test('new interface: a session that expires over a form keeps the form or asks (R3-03), and the dialog starts on its field (R3-24)', async ({ page }) => {
  await signInNext(page);
  await page.getByRole('link', { name: 'Settings' }).first().click();
  await page.getByRole('link', { name: 'Groups' }).first().click();
  await page.getByRole('button', { name: /New Group/ }).first().click();
  const form = page.getByRole('dialog', { name: 'New Group' });
  await form.getByRole('textbox', { name: 'Name' }).fill('qa-expired');
  await page.context().clearCookies();
  await form.getByRole('button', { name: 'Create Group' }).click();
  const expired = page.getByRole('dialog', { name: 'Session Expired' });
  await expect(expired).toBeVisible();
  await expect(expired.getByRole('textbox', { name: 'Admin Password' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(nextAsk(page)).toBeVisible();
  await nextAsk(page).getByRole('button', { name: 'Keep Editing' }).click();
  await expect(form.getByRole('textbox', { name: 'Name' })).toHaveValue('qa-expired');
});

test('new interface: Cancel with typed input asks (R3-02)', async ({ page }) => {
  await signInNext(page);
  await page.getByRole('link', { name: 'Settings' }).first().click();
  await page.getByRole('link', { name: 'Groups' }).first().click();
  await page.getByRole('button', { name: /New Group/ }).first().click();
  const form = page.getByRole('dialog', { name: 'New Group' });
  await form.getByRole('textbox', { name: 'Name' }).fill('qa-cancel');
  await form.getByRole('button', { name: 'Cancel' }).click();
  await expect(nextAsk(page)).toBeVisible();
});

test('classic: Create backend and Review & apply with missing fields focus the first invalid field (R2-21)', async ({ page }) => {
  await signInClassic(page);
  await page.goto('/_/admin/storage/backends');
  await page.getByRole('button', { name: /New backend/i }).first().click();
  await page.getByRole('button', { name: /Create backend/ }).click();
  await expect(page.getByLabel('Backend name')).toBeFocused();

  await page.goto('/_/admin/storage/replication');
  await page.getByRole('button', { name: /New rule|Add rule|New replication/i }).first().click();
  await page.getByRole('button', { name: /Review & apply/ }).first().click();
  await expect.poll(() => focused(page)).not.toBe('BODY');
  await expect(page.locator('.ant-drawer-open').getByRole('combobox').first()).toBeFocused();
});
