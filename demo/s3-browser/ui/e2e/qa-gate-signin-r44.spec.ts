/**
 * UX hunt r44, R44-1: an admin who signs in inside the Settings gate (no reload, open access) gets the tick
 * dialog when "Save and Start" moves the backend to a directory that holds stored objects. Before, no dialog
 * opened and the page printed the raw refusal.
 *
 * Open-mode proxy (scripts/qa-e2e.sh). Nightly; it skips itself without QA_REGRESSION=1.
 */
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test, expect, proxy } from './fixtures';

const PASSWORD = 'testpass';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.use({ viewport: { width: 1280, height: 900 } });

test('R44-1: Save and Start after an in-page sign-in opens the tick dialog, and Apply Change finishes the setup', async ({ page }) => {
  // A directory that holds a .dg-root file: the proxy accepts it as a place for stored objects.
  const other = join(proxy.dataDir, '..', 'r44-other');
  mkdirSync(other, { recursive: true });
  writeFileSync(join(other, '.dg-root'), '');

  await page.goto('/_/admin/setup?ui=next');
  await page.getByLabel('Admin Password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Setup Wizard' })).toBeVisible({ timeout: 30_000 });

  const start = page.getByRole('button', { name: 'Start Over Anyway' });
  const next = page.getByRole('button', { name: 'Next', exact: true });
  await expect(start.or(next)).toBeVisible({ timeout: 30_000 });
  if (await start.isVisible()) await start.click();
  await next.click();
  await page.getByLabel('Data Directory', { exact: true }).fill(other);
  await next.click();
  await page.getByLabel('Access Key ID', { exact: true }).fill('R44ADMINKEY000001');
  await page.getByLabel('Secret Access Key', { exact: true }).fill('r44-secret-not-real-0123456789');
  await page.getByLabel('Confirm Secret Access Key', { exact: true }).fill('r44-secret-not-real-0123456789');
  await next.click();
  await next.click();
  await page.getByRole('button', { name: 'Save and Start' }).click();

  const ask = page.getByRole('alertdialog', { name: 'Apply the Change?' });
  await expect(ask).toBeVisible({ timeout: 30_000 });
  await expect(ask.getByText('Stored Objects Not Served')).toBeVisible();
  // The row is the label of its box: a click on its text ticks it.
  await ask.getByText(/now points to another place/).click();
  await expect(ask.getByRole('checkbox')).toBeChecked();
  await ask.getByRole('button', { name: 'Apply Change' }).click();
  // The setup ends with a warning about the moved backend, as text and not as a failure.
  await expect(page.getByText(/The configuration is applied/)).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole('alert').filter({ hasText: /now points to another place/ })).toHaveCount(0);
});
