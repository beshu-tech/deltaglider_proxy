/**
 * Settings that stay after a bucket is deleted (UX hunt r36), against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * Both Delete Bucket dialogs name the settings that stay and say that a new bucket with the name is public at once;
 * the classic list counts the names with settings and no bucket; the page of such a name makes no encryption claim.
 * Nightly; it skips itself without QA_REGRESSION=1.
 */
import { test, expect, request, type Page, proxy } from './fixtures';
import { putConfirmingOpenAccess } from './openAccess';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

/** A public bucket with a quota, then no bucket: the settings stay in the config. */
async function publicBucket(name: string) {
  const api = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  const backends = (await (await api.get('/_/api/admin/backends')).json()) as { backends: { name: string }[] };
  const made = await api.post('/_/api/admin/buckets', { data: { name, backend_name: backends.backends[0].name } });
  expect(made.ok(), await made.text()).toBe(true);
  const section = await api.get('/_/api/admin/config/section/storage');
  const put = await putConfirmingOpenAccess(api, '/_/api/admin/config/section/storage', {
    headers: { 'if-match': section.headers().etag ?? '' },
    data: { buckets: { [name]: { public: true, quota_bytes: 2 * 1024 ** 3 } } },
  });
  expect(put.status(), await put.text()).toBe(200);
  return api;
}

async function signIn(page: Page, ui: 'classic' | 'next', url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

const SAYS = [/Its settings stay \(a quota of 2\.0 GiB/, /is public at once: anyone can read it without credentials/];

test('classic: Delete Bucket names the settings that stay; the list counts them afterwards', async ({ page }) => {
  const name = `r36-cl-${RUN}`;
  const api = await publicBucket(name);
  await signIn(page, 'classic', '/_/admin/storage/buckets');
  await expect(page.getByText(name, { exact: true }).first()).toBeVisible({ timeout: 30_000 });
  await page.goto('/_/browse/?ui=classic');
  await page.getByLabel(`Actions for bucket ${name}`).click();
  await page.getByRole('menuitem', { name: /Delete bucket/ }).click();
  const dialog = page.getByRole('dialog');
  for (const says of SAYS) await expect(dialog).toContainText(says);
  await page.screenshot({ path: test.info().outputPath('delete-classic.png') });
  await dialog.getByRole('button', { name: 'Delete' }).click();
  await expect.poll(async () => (await api.get('/_/api/admin/config/section/storage')).text()).toContain(name);
  await page.goto('/_/admin/storage/buckets?ui=classic');
  await expect(page.getByText(/\d+ names? (has|have) settings and no bucket/)).toBeVisible();
  // The row of the name holds it in a field, with the chips of its settings.
  await expect(page.getByText('Bucket not found')).toBeVisible();
  await expect(page.getByText('⚠ Public bucket').last()).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('list-classic.png') });
  await api.dispose();
});

test('next: Delete Bucket names the settings that stay; the page of the leftover name makes no encryption claim', async ({ page }) => {
  const name = `r36-nx-${RUN}`;
  const api = await publicBucket(name);
  await signIn(page, 'next', '/_/admin/storage/buckets?ui=next');
  await page.getByRole('button', { name: `${name} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Delete Bucket…' }).click();
  const dialog = page.getByRole('alertdialog');
  for (const says of SAYS) await expect(dialog).toContainText(says);
  await page.screenshot({ path: test.info().outputPath('delete-next.png') });
  await dialog.getByRole('button', { name: 'Delete Bucket' }).click();
  await expect(page.getByText(`Bucket ${name} deleted`)).toBeVisible();
  await page.goto(`/_/admin/storage/buckets/${name}?ui=next`);
  await expect(page.getByText(`No bucket named ${name} exists`)).toBeVisible();
  await expect(page.locator('body')).not.toContainText(/Encryption unknown|backend that is not defined/);
  await expect(page.getByRole('heading', { name: 'Encryption' })).toHaveCount(0);
  await api.dispose();
});
