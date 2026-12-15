/**
 * Browser-dependent behaviour, run in every browser project of playwright.config.ts (Chromium always,
 * Firefox when it is installed): Ctrl+K opens the Go To palette, a case-only rename keeps one object,
 * and a folder pick through input[webkitdirectory] uploads the folder with its paths.
 */
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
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

test('a folder pick through input[webkitdirectory] uploads the files with their folder paths', async ({ page, baseURL }) => {
  const BUCKET = bucketOf();
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'xb-'));
  const root = path.join(dir, 'pick-me');
  fs.mkdirSync(path.join(root, 'sub'), { recursive: true });
  fs.writeFileSync(path.join(root, 'a.txt'), 'a');
  fs.writeFileSync(path.join(root, 'sub', 'b.txt'), 'b');
  try {
    await page.goto(`/_/browse/${BUCKET}/?ui=classic`);
    await page.getByRole('button', { name: 'Upload files' }).click();
    await page.locator('input[webkitdirectory]').setInputFiles(root);
    await expect(page.getByRole('region', { name: 'Files to upload' })).toContainText('pick-me/sub/b.txt');
    await page.getByRole('button', { name: /Upload 2 files/ }).click();
    const api = await request.newContext({ baseURL });
    await expect
      .poll(async () => ((await (await api.get(`/${BUCKET}?list-type=2&prefix=pick-me/`)).text()).match(/<Key>[^<]*<\/Key>/g) ?? []).sort())
      .toEqual(['<Key>pick-me/a.txt</Key>', '<Key>pick-me/sub/b.txt</Key>']);
    await api.dispose();
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
