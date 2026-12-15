/**
 * QA pass, the next user of a tab on the new interface (?ui=next), against a real proxy (scripts/qa-e2e.sh,
 * bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * Sign Out does not reload the page: what the first admin read stays in the query cache unless sign-out empties it.
 * The check holds the answer of the second sign-in's first read and looks at what the page shows meanwhile.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';
const SESSIONS = '/_/api/admin/sessions';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

async function signIn(page: Page) {
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

/** The Sessions page by the links of the app: a reload would empty the cache by itself. */
async function openSessionsInApp(page: Page) {
  await page.getByRole('link', { name: 'Settings' }).first().click();
  await page.getByRole('link', { name: 'Sessions' }).first().click();
  await expect(page.getByRole('heading', { level: 1, name: 'Sessions' })).toBeVisible({ timeout: 30_000 });
}

test('after Sign Out and a new sign-in, a page shows no read of the first sign-in while its own read is on the way', async ({ page }) => {
  let reads = 0;
  let hold: Promise<void> | null = null;
  await page.route((url) => url.pathname === SESSIONS, async (route) => {
    reads += 1;
    if (hold) await hold;
    await route.fallback();
  });
  await page.goto('/_/browse?ui=next');
  await signIn(page);
  await openSessionsInApp(page);
  await expect(page.getByText('This browser')).toBeVisible({ timeout: 30_000 });
  const first = reads;
  expect(first, 'the first sign-in read the sessions').toBeGreaterThan(0);

  // Sign Out from the file browser, then sign in again, without a reload.
  await page.getByRole('link', { name: 'Objects' }).first().click();
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await page.getByRole('menuitem', { name: 'Sign Out' }).click();
  const confirm = page.getByRole('alertdialog').or(page.getByRole('dialog'));
  if (await confirm.getByRole('button', { name: /^Sign Out$/i }).count()) await confirm.getByRole('button', { name: /^Sign Out$/i }).click();
  await expect(page.getByRole('textbox', { name: 'Admin password' })).toBeVisible({ timeout: 30_000 });
  await signIn(page);

  let release = () => {};
  hold = new Promise<void>((r) => (release = r));
  await openSessionsInApp(page);
  await expect.poll(() => reads, { message: 'the page reads the sessions again' }).toBeGreaterThan(first);
  await expect(page.getByText('This browser'), 'no row of the first sign-in while the read is held').toHaveCount(0);
  release();
  await expect(page.getByText('This browser')).toBeVisible({ timeout: 30_000 });
});
