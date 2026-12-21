/** UX hunt r11, forms: the classic Upload page asks before it replaces, Copy To opens without an error, one overwrite question. */
import { test, expect, request, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const BUCKET = `fr11-${Date.now().toString(36)}`;
const SHOTS = process.env.FORMS_R11_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

test.beforeAll(async ({ baseURL }) => {
  const api = await request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  for (const key of ['dup.txt', 'other.txt', 'dest/dup.txt']) expect((await api.put(`/${BUCKET}/${key}`, { data: `old ${key}` })).ok()).toBe(true);
  await api.dispose();
});

for (const width of [1280, 390]) {
  test(`classic Upload asks Skip Existing or Replace Existing for an existing name, at ${width} px`, async ({ page, baseURL }) => {
    await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
    await page.setViewportSize({ width, height: 844 });
    await page.goto(`/_/browse/${BUCKET}/?ui=classic`);
    await page.getByRole('button', { name: 'Upload files' }).or(page.getByRole('link', { name: 'Upload files' })).first().click();
    await page.locator('input[type=file]').first().setInputFiles([
      { name: 'dup.txt', mimeType: 'text/plain', buffer: Buffer.from('new dup') },
      { name: `fresh-${width}.txt`, mimeType: 'text/plain', buffer: Buffer.from('fresh') },
    ]);
    await page.getByRole('button', { name: /Upload 2 files to/ }).click();
    const ask = page.getByRole('dialog', { name: /“dup.txt” already exists here/ });
    await expect(ask).toBeVisible();
    const skip = ask.getByRole('button', { name: 'Skip Existing' });
    const replace = ask.getByRole('button', { name: 'Replace Existing' });
    await expect(skip).toHaveClass(/ant-btn-primary/);
    await expect(replace).toHaveClass(/ant-btn-dangerous/);
    await expect(replace).not.toHaveClass(/ant-btn-primary/);
    await shot(page, `classic-upload-ask-${width}`);
    await skip.click();
    await expect(page.getByRole('listitem', { name: new RegExp(`fresh-${width}.txt`) })).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('Not uploaded: an object with this name already exists')).toBeVisible();
    await shot(page, `classic-upload-skipped-${width}`);
    const api = await request.newContext({ baseURL });
    expect(await (await api.get(`/${BUCKET}/dup.txt`)).text(), 'Skip Existing kept the object').toBe('old dup.txt');
    await api.dispose();
  });
}

test('next Copy To opens on the current folder with no error, and a copy onto an existing name asks with Skip Existing as the primary button', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'other.txt' })).toBeVisible({ timeout: 30_000 });
  await page.getByRole('button', { name: 'other.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Copy To…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Copy To' });
  await expect(dialog.getByRole('textbox', { name: 'Folder' })).toBeVisible();
  await expect(dialog).not.toContainText('already in this folder');
  await shot(page, 'next-copyto-open');
  await dialog.getByRole('textbox', { name: 'Folder' }).fill('x');
  await dialog.getByRole('textbox', { name: 'Folder' }).fill('');
  await expect(dialog).toContainText('already in this folder');
  await shot(page, 'next-copyto-after-change');
  await dialog.getByRole('textbox', { name: 'Folder' }).fill('dest');
  await page.keyboard.press('Escape');
  await page.getByRole('alertdialog', { name: 'Discard Your Input?' }).getByRole('button', { name: 'Discard' }).click();
  await page.getByRole('button', { name: 'dup.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Copy To…' }).click();
  await page.getByRole('dialog', { name: 'Copy To' }).getByRole('textbox', { name: 'Folder' }).fill('dest');
  await page.getByRole('dialog', { name: 'Copy To' }).getByRole('button', { name: 'Copy 1 Object' }).click();
  const ask = page.getByRole('alertdialog');
  await expect(ask).toBeVisible();
  await expect(ask.getByRole('button', { name: 'Skip Existing' })).toHaveClass(/kit-btn--suggested/);
  await expect(ask.getByRole('button', { name: 'Replace Existing' })).toHaveClass(/kit-btn--danger-quiet/);
  await shot(page, 'next-conflict-ask');
});
