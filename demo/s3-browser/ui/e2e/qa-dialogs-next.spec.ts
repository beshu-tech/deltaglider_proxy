/**
 * QA pass, the discard question on the new interface (?ui=next), against a real proxy (scripts/qa-e2e.sh,
 * bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Browser Back is a router event, not a key press: a dialog with typed input must ask first (R2-02).
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

async function signIn(page: Page) {
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

/** The Users page by the links of the app, so Back has a page to return to. */
async function openUsersInApp(page: Page) {
  await page.goto('/_/browse?ui=next');
  await signIn(page);
  await page.getByRole('link', { name: 'Settings' }).first().click();
  await page.getByRole('link', { name: 'Users' }).first().click();
  await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible({ timeout: 30_000 });
}

const question = (page: Page) => page.getByRole('alertdialog', { name: 'Discard Your Input?' });

test('browser Back with typed input in a dialog asks first, and Keep Editing keeps the dialog', async ({ page }) => {
  await openUsersInApp(page);
  await page.locator('button.kit-btn--pill', { hasText: 'New User…' }).click();
  const dialog = page.getByRole('dialog', { name: 'New User' });
  await dialog.getByRole('textbox', { name: 'Name' }).fill('back-guard-user');

  await page.goBack();
  await expect(question(page)).toBeVisible();
  await question(page).getByRole('button', { name: 'Keep Editing' }).click();
  await expect(question(page)).toBeHidden();
  await expect(dialog.getByRole('textbox', { name: 'Name' })).toHaveValue('back-guard-user');
});

test('browser Back with typed input closes the dialog and stays on the page when the answer is Discard', async ({ page }) => {
  await openUsersInApp(page);
  await page.locator('button.kit-btn--pill', { hasText: 'New User…' }).click();
  const dialog = page.getByRole('dialog', { name: 'New User' });
  await dialog.getByRole('textbox', { name: 'Name' }).fill('back-guard-user');

  await page.goBack();
  await question(page).getByRole('button', { name: 'Discard' }).click();
  await expect(page.getByRole('dialog', { name: 'New User' })).toBeHidden();
  await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible();
});

test('browser Back with an untouched dialog closes it, asks nothing and stays on the page', async ({ page }) => {
  await openUsersInApp(page);
  await page.locator('button.kit-btn--pill', { hasText: 'New User…' }).click();
  await expect(page.getByRole('dialog', { name: 'New User' })).toBeVisible();

  await page.goBack();
  await expect(question(page)).toBeHidden();
  await expect(page.getByRole('dialog', { name: 'New User' })).toBeHidden();
  await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible();
});
