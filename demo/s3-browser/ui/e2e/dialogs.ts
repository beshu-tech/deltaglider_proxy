import { expect, type Locator, type Page } from './fixtures';

/** Esc on a dialog that holds typed input asks first; this answers Discard. */
export async function escapeDiscarding(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  await page.getByRole('alertdialog', { name: 'Discard Your Input?' }).getByRole('button', { name: 'Discard' }).click();
  await expect(page.getByRole('alertdialog', { name: 'Discard Your Input?' })).toBeHidden();
}

/** Cancel on a dialog that holds typed input asks first; this answers Discard. */
export async function cancelDiscarding(page: Page, dialog: Locator): Promise<void> {
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await page.getByRole('alertdialog', { name: 'Discard Your Input?' }).getByRole('button', { name: 'Discard' }).click();
  await expect(page.getByRole('alertdialog', { name: 'Discard Your Input?' })).toBeHidden();
}
