import { test, expect } from './fixtures';

/** Matches `TEST_BOOTSTRAP_PASSWORD` in `tests/common/mod.rs`. */
const TEST_BOOTSTRAP_PASSWORD = 'testpass';
const CREDS = '/_/admin/access/credentials?ui=next';
const EFFECT = 'Anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed';

test.describe.configure({ timeout: 120_000 });
// Needs the bootstrap pair (`E2E_AUTH=bootstrap ./scripts/e2e-smoke.sh`).
test.skip(process.env.E2E_AUTH !== 'bootstrap', 'bootstrap-auth flow');

// Open access with the bootstrap pair changes nothing (the pair still signs): no tick.
// Removing the pair then opens every bucket: the confirm dialog names that and waits for the tick.
test('open access asks no tick while the bootstrap pair signs; removing the pair asks the tick', async ({ page }) => {
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.goto(CREDS);
  await expect(page.getByRole('textbox', { name: 'Admin password' })).toBeVisible({ timeout: 60_000 });
  await page.getByRole('textbox', { name: 'Admin password' }).fill(TEST_BOOTSTRAP_PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Credentials & Mode' })).toBeVisible({ timeout: 30_000 });
  const host = page.getByRole('alertdialog', { name: 'Apply the Change?' });
  // Outside the public prefix `pub/`: refused while any key signs.
  const anonymousRead = async () => (await page.request.get('/qa-public/private/none.txt')).status();

  try {
    await page.getByRole('button', { name: 'Change Authentication Mode…' }).click();
    const auth = page.getByRole('dialog', { name: 'Change Authentication Mode' });
    await auth.getByText('Open access', { exact: true }).click();
    await auth.getByRole('button', { name: 'Continue' }).click();
    await auth.getByRole('button', { name: 'Turn On Open Access' }).click();
    await expect(auth).toHaveCount(0, { timeout: 30_000 });
    await expect(host).toHaveCount(0);
    expect(await anonymousRead()).toBe(403);

    await page.getByRole('button', { name: 'Remove Credentials…' }).click();
    const remove = page.getByRole('alertdialog', { name: 'Remove Bootstrap Credentials?' });
    await remove.getByRole('button', { name: 'Remove Credentials' }).click();
    await expect(host).toBeVisible({ timeout: 30_000 });
    await expect(host.getByText('Access Without a Key')).toBeVisible();
    const tick = host.getByRole('checkbox', { name: EFFECT });
    const row = host.locator('label.kit-row').filter({ has: page.getByRole('checkbox', { name: EFFECT }) });
    const apply = host.getByRole('button', { name: 'Apply Change' });
    await expect(apply).toBeDisabled();
    await row.click();
    await expect(tick).toBeChecked();
    await expect(apply).toBeEnabled();
    await row.click();
    await expect(apply).toBeDisabled();
    // The other specs of this worker need the pair: cancel instead of applying.
    await host.getByRole('button', { name: 'Cancel' }).click();
    await expect(host).toHaveCount(0);
    await expect(remove.getByRole('alert')).toHaveCount(0);
    expect(await anonymousRead()).toBe(403);
  } finally {
    const read = await page.request.get('/_/api/admin/config/section/access');
    const put = await page.request.put('/_/api/admin/config/section/access', {
      data: { authentication: null },
      headers: { 'If-Match': read.headers()['etag'] ?? '*' },
    });
    expect(put.ok(), await put.text()).toBe(true);
  }
});
