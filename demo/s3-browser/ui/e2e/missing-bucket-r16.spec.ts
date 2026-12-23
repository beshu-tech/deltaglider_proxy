/**
 * A bucket that does not exist answers 404 on every bucket route of the admin API. These checks run the
 * screens that can ask for such a bucket (a stale address, the New Bucket dialog, a rule whose bucket was
 * deleted) and expect plain words, no failed request of the 5xx kind, and no uncaught error.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const GHOST = 'ghost-r16';
const KEEP = 'keep-r16';
const RULE = 'ghost-rule-r16';

/** What the page did wrong while it ran: uncaught errors and admin answers of 5xx. */
function watch(page: Page) {
  const problems: string[] = [];
  const answers: { url: string; status: number }[] = [];
  page.on('pageerror', (e) => problems.push(`uncaught: ${e.message}`));
  page.on('response', (r) => {
    if (!r.url().includes('/_/api/admin/')) return;
    answers.push({ url: r.url().replace(/^.*\/_\/api\/admin\//, ''), status: r.status() });
    if (r.status() >= 500) problems.push(`${r.status()} ${r.url()}`);
  });
  return { problems, answers };
}

async function seed(page: Page, baseURL: string | undefined) {
  const http = page.context().request;
  const login = await http.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await http.put(`/${KEEP}`);
  await http.put(`/${GHOST}`);
  const section = await http.get('/_/api/admin/config/section/storage');
  const put = await http.put('/_/api/admin/config/section/storage', {
    headers: { 'if-match': section.headers().etag ?? '' },
    data: {
      lifecycle: {
        enabled: true,
        tick_interval: '1h',
        rules: [{ name: RULE, enabled: true, bucket: GHOST, prefix: '', action: { type: 'delete' }, expire_after: '1d', batch_size: 100, include_globs: [], exclude_globs: [] }],
      },
    },
  });
  expect(put.status(), await put.text()).toBe(200);
  expect((await http.delete(`/${GHOST}`)).status()).toBe(204);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

const PLAIN_BAD = /internal|\[object|undefined|\(404\)|\/_\/api\//i;

test('a stale address of a deleted bucket shows no crash and no raw error', async ({ page, baseURL }, info) => {
  await seed(page, baseURL);
  const seen = watch(page);
  await page.goto(`/_/browse/${GHOST}/?ui=next`);
  await page.waitForTimeout(2500);
  await info.attach('stale-address', { body: await page.screenshot(), contentType: 'image/png' });
  await expect(page.getByText('No Bucket Named “ghost-r16”')).toBeVisible();
  expect(await page.locator('body').innerText()).not.toMatch(PLAIN_BAD);
  expect(seen.problems).toEqual([]);
});

test('the New Bucket dialog asks about a name that does not exist yet and shows no error', async ({ page, baseURL }, info) => {
  await seed(page, baseURL);
  const seen = watch(page);
  await page.goto(`/_/browse/${KEEP}/?ui=next`);
  await page.getByRole('button', { name: 'New Bucket…' }).first().click();
  const dialog = page.getByRole('dialog', { name: 'New Bucket' });
  await dialog.getByRole('textbox').first().fill('brand-new-r16');
  await page.waitForTimeout(1500);
  await info.attach('new-bucket-dialog', { body: await page.screenshot(), contentType: 'image/png' });
  expect(await dialog.innerText()).not.toMatch(PLAIN_BAD);
  expect(seen.answers.filter((a) => a.status >= 400 && !a.url.startsWith('config/'))).toEqual([]);
  expect(seen.problems).toEqual([]);
});

test('a lifecycle rule of a deleted bucket previews in plain words', async ({ page, baseURL }, info) => {
  await seed(page, baseURL);
  const seen = watch(page);
  await page.goto('/_/admin/storage/lifecycle?ui=next');
  await page.getByRole('button', { name: `${RULE} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Preview…' }).click();
  const dialog = page.getByRole('alertdialog', { name: `Preview of ${RULE}` });
  await expect(dialog).toContainText('Bucket ghost-r16 does not exist');
  await info.attach('rule-preview', { body: await page.screenshot(), contentType: 'image/png' });
  expect(await dialog.innerText()).not.toMatch(PLAIN_BAD);
  expect(seen.problems).toEqual([]);
});

test('the rule drawer of a deleted bucket says the bucket does not exist', async ({ page, baseURL }, info) => {
  await seed(page, baseURL);
  const seen = watch(page);
  await page.goto('/_/admin/storage/lifecycle?ui=next');
  await page.getByRole('button', { name: `${RULE} Menu` }).click();
  await page.getByRole('menuitem', { name: /^Edit/ }).click();
  const drawer = page.getByRole('dialog').first();
  await expect(drawer).toContainText(/does not exist/i);
  await info.attach('rule-drawer', { body: await page.screenshot(), contentType: 'image/png' });
  expect(await drawer.innerText()).not.toMatch(PLAIN_BAD);
  expect(seen.problems).toEqual([]);
});
