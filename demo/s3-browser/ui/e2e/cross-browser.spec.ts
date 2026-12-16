/**
 * Browser-dependent behaviour, run in every browser project of playwright.config.ts (Chromium always,
 * Firefox when it is installed): Ctrl+K opens the Go To palette, a case-only rename keeps one object,
 * and a dropped folder uploads its files with their folder paths.
 */
import { test, expect, request } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const STAMP = Date.now().toString(36);
/** One bucket per browser project: the tests of one project change what they find. */
const bucketOf = () => `xb-${test.info().project.name}-${STAMP}`;

test.beforeAll(async ({ baseURL }) => {
  const BUCKET = bucketOf();
  const api = await request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  expect((await api.put(`/${BUCKET}/Case-Test.txt`, { data: 'one' })).ok()).toBe(true);
  await api.dispose();
});

test('Ctrl+K opens the Go To palette', async ({ page }) => {
  const BUCKET = bucketOf();
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('link', { name: 'Case-Test.txt' })).toBeVisible({ timeout: 30_000 });
  await page.keyboard.press('Control+k');
  await expect(page.getByRole('combobox', { name: 'Go To' })).toBeVisible();
});

test('a case-only rename keeps one object, under the new name', async ({ page, baseURL }) => {
  const BUCKET = bucketOf();
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await page.getByRole('button', { name: 'Case-Test.txt Menu' }).click();
  await page.getByRole('menuitem', { name: 'Rename…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Rename' });
  const name = dialog.getByRole('textbox');
  await name.fill('case-test.txt');
  await dialog.getByRole('button', { name: 'Rename' }).click();
  await expect(page.getByRole('link', { name: 'case-test.txt', exact: true })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole('link', { name: 'Case-Test.txt', exact: true })).toHaveCount(0);
  const api = await request.newContext({ baseURL });
  const listing = await (await api.get(`/${BUCKET}?list-type=2`)).text();
  await api.dispose();
  expect(listing.match(/<Key>[^<]*<\/Key>/g)).toEqual(['<Key>case-test.txt</Key>']);
});

test('a dropped folder uploads its files with their folder paths', async ({ page, baseURL }) => {
  const BUCKET = bucketOf();
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const list = page.getByRole('link', { name: 'case-test.txt' }).or(page.getByRole('link', { name: 'Case-Test.txt' }));
  await expect(list.first()).toBeVisible({ timeout: 30_000 });
  // The drop walk (entries to File names with the folder path) is covered by droppedFiles.test.ts; this proves the path reaches the keys.
  await list.first().evaluate((row) => {
    const dt = new DataTransfer();
    dt.items.add(new File(['a'], 'pick-me/a.txt'));
    dt.items.add(new File(['b'], 'pick-me/sub/b.txt'));
    row.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
  });
  const api = await request.newContext({ baseURL });
  await expect
    .poll(async () => ((await (await api.get(`/${BUCKET}?list-type=2&prefix=pick-me/`)).text()).match(/<Key>[^<]*<\/Key>/g) ?? []).sort())
    .toEqual(['<Key>pick-me/a.txt</Key>', '<Key>pick-me/sub/b.txt</Key>']);
  await api.dispose();
});
