/**
 * A list refresh that lands while a row menu is open leaves the menu open (the refresh in flight is held, the menu opens, the refresh ends).
 */
import { test, expect, request, type Route } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const BUCKET = `rm-${Date.now().toString(36)}`;

test.beforeAll(async ({ playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  for (const key of ['docs/readme.md', 'docs/zzz.txt']) expect((await api.put(`/${BUCKET}/${key}`, { data: Buffer.alloc(4_000, 7) })).ok()).toBe(true);
  await api.dispose();
});

test('a list refresh that ends while a row menu is open keeps the menu open', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const main = page.getByRole('main');
  await page.goto(`/_/browse/${BUCKET}/docs/?ui=next`);
  await expect(main.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });

  // Hold the next listing, start it with Refresh, and open the row menu while it is in flight.
  const held: Route[] = [];
  const isList = (url: URL) => url.pathname.replace(/\/$/, '') === `/${BUCKET}` && url.searchParams.has('list-type');
  await page.route(isList, (route) => void held.push(route));
  await page.getByRole('button', { name: 'Folder Menu' }).click();
  await page.getByRole('menuitem', { name: 'Refresh' }).click();
  await expect.poll(() => held.length, { message: 'the refresh is in flight' }).toBeGreaterThan(0);
  await page.getByRole('button', { name: 'readme.md Menu' }).click();
  await expect(page.getByRole('menuitem', { name: 'Download' })).toBeVisible();

  // A new object above the row: the listing that ends now has another row set.
  const api = await request.newContext({ baseURL: new URL(page.url()).origin });
  expect((await api.put(`/${BUCKET}/docs/aaa.txt`, { data: 'a' })).ok()).toBe(true);
  await api.dispose();
  const ended = page.waitForResponse((r) => isList(new URL(r.url())));
  await Promise.all(held.map((r) => r.continue()));
  await ended;
  await page.unroute(isList);
  await expect(main.getByRole('link', { name: 'aaa.txt' })).toBeVisible();
  await expect(page.getByRole('menuitem', { name: 'Download' }), 'the menu survives the refresh').toBeVisible();
});
