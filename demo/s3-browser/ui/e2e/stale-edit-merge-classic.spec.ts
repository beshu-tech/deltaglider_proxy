/**
 * Two tabs edit one bucket in the classic Buckets page. Tab A applies a quota while tab B holds an older read.
 * B's apply merges its own edits onto the new read: a value that only A changed survives, and a value that
 * both tabs changed is listed and written only after B ticks "Overwrite" (or takes the server values).
 */
import { test, expect, type BrowserContext, type Locator, type Page } from './fixtures';

type Api = BrowserContext['request'];

const PASSWORD = 'testpass';
const GiB = 1024 ** 3;
const STORAGE = '/_/api/admin/config/section/storage';
const RUN = Date.now().toString(36);

test.describe.configure({ timeout: 90_000 });
test.use({ actionTimeout: 15_000 });

/** A bucket with a quota of 8 GiB; the context is signed in. */
async function seed(context: BrowserContext, baseURL: string | undefined, name: string): Promise<Api> {
  const api = context.request;
  const headers = { Origin: baseURL ?? '' };
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD }, headers })).ok()).toBe(true);
  const backends = (await (await api.get('/_/api/admin/backends', { headers })).json()) as { backends: { name: string }[] };
  const made = await api.post('/_/api/admin/buckets', { headers, data: { name, backend_name: backends.backends[0].name } });
  expect(made.ok(), await made.text()).toBe(true);
  const section = await api.get(STORAGE, { headers });
  const put = await api.put(STORAGE, { headers: { ...headers, 'if-match': section.headers().etag ?? '' }, data: { buckets: { [name]: { quota_bytes: 8 * GiB } } } });
  expect(put.status(), await put.text()).toBe(200);
  await context.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
  return api;
}

/** The bucket policy that the server holds now. */
async function stored(api: Api, name: string): Promise<{ quota_bytes?: number; compression?: boolean }> {
  const body = (await (await api.get(STORAGE)).json()) as { buckets?: Record<string, { quota_bytes?: number; compression?: boolean }> };
  return body.buckets?.[name] ?? {};
}

async function openBucket(page: Page, name: string) {
  await page.goto('/_/admin/storage/buckets?ui=classic');
  await page.getByText(name, { exact: true }).first().click();
  await expect(page.getByRole('textbox', { name: 'Quota' })).toHaveValue('8');
}

async function setQuota(page: Page, gib: string) {
  const quota = page.getByRole('textbox', { name: 'Quota' });
  await quota.fill(gib);
  await quota.press('Tab');
}

async function compressionOff(page: Page) {
  await page.getByRole('combobox', { name: 'Compression' }).click();
  await page.locator('.ant-select-item-option').filter({ hasText: /^Off$/ }).click();
}

const review = (page: Page) => page.getByRole('dialog').filter({ has: page.getByTestId('apply-dialog-confirm') });

/** A click that lands while the modal still zooms in is lost under load: wait for the zoom to end. */
async function settled(dialog: Locator) {
  await expect(dialog).toBeVisible();
  await expect(dialog).not.toHaveClass(/ant-zoom-(appear|enter)/);
}

async function openReview(page: Page) {
  await page.getByRole('button', { name: 'Review & apply' }).click();
  await settled(review(page));
}

/** Apply; a 409 on the way opens the conflict dialog, whose review is applied too. */
async function applyThrough(page: Page) {
  await settled(review(page));
  await review(page).getByTestId('apply-dialog-confirm').click();
  const conflict = page.getByRole('dialog', { name: /changed in another tab or by another admin/ });
  await expect(review(page).or(conflict)).toBeHidden({ timeout: 2_000 }).catch(async () => {
    if (!(await conflict.isVisible())) return;
    await settled(conflict);
    await conflict.getByRole('button', { name: 'Review my edits against the new version' }).click();
    await settled(review(page));
    await review(page).getByTestId('apply-dialog-confirm').click();
  });
  await expect(review(page)).toBeHidden();
}

/** Tab A sets 9 GiB and applies it; tab B still shows 8 GiB. */
async function twoTabs(context: BrowserContext, page: Page, name: string): Promise<Page> {
  const b = await context.newPage();
  await openBucket(page, name);
  await openBucket(b, name);
  await setQuota(page, '9');
  await openReview(page);
  await applyThrough(page);
  return b;
}

test('a value that only the other tab changed survives an edit of another value', async ({ context, page, baseURL }) => {
  const name = `stale-a-${RUN}`;
  const api = await seed(context, baseURL, name);
  const b = await twoTabs(context, page, name);
  await expect.poll(async () => (await stored(api, name)).quota_bytes).toBe(9 * GiB);
  await compressionOff(b);
  await openReview(b);
  await expect(b.getByTestId('apply-dialog-conflicts')).toHaveCount(0);
  await applyThrough(b);
  expect(await stored(api, name)).toMatchObject({ quota_bytes: 9 * GiB, compression: false });
});

test('a value that both tabs changed is listed, and Apply waits for the overwrite tick', async ({ context, page, baseURL }) => {
  const name = `stale-b-${RUN}`;
  const api = await seed(context, baseURL, name);
  const b = await twoTabs(context, page, name);
  await setQuota(b, '7');
  await compressionOff(b);
  await openReview(b);
  const conflicts = b.getByTestId('apply-dialog-conflicts');
  await expect(conflicts).toContainText(`Bucket ${name} · Quota: on the server now 9 GiB, your value 7 GiB`);
  await expect(review(b).getByTestId('apply-dialog-confirm')).toBeDisabled();
  await b.getByTestId('apply-dialog-overwrite').click();
  await expect(review(b).getByTestId('apply-dialog-confirm')).toBeEnabled();
  await applyThrough(b);
  expect(await stored(api, name)).toMatchObject({ quota_bytes: 7 * GiB, compression: false });
});

test('"Use the server values" keeps the other tab\'s value and the rest of the edits', async ({ context, page, baseURL }) => {
  const name = `stale-c-${RUN}`;
  const api = await seed(context, baseURL, name);
  const b = await twoTabs(context, page, name);
  await setQuota(b, '7');
  await compressionOff(b);
  await openReview(b);
  await review(b).getByRole('button', { name: 'Use the server values' }).click();
  await expect(b.getByTestId('apply-dialog-conflicts')).toHaveCount(0);
  await expect(b.getByRole('textbox', { name: 'Quota' })).toHaveValue('9');
  await applyThrough(b);
  expect(await stored(api, name)).toMatchObject({ quota_bytes: 9 * GiB, compression: false });
});

test('a 409 under an open review: the next review lists only this tab\'s edit', async ({ context, page, baseURL }) => {
  const name = `stale-d-${RUN}`;
  const api = await seed(context, baseURL, name);
  const b = await context.newPage();
  await openBucket(page, name);
  await openBucket(b, name);
  await compressionOff(b);
  await openReview(b);
  await setQuota(page, '9');
  await openReview(page);
  await applyThrough(page);
  await expect.poll(async () => (await stored(api, name)).quota_bytes).toBe(9 * GiB);

  await review(b).getByTestId('apply-dialog-confirm').click();
  const conflict = b.getByRole('dialog', { name: /changed in another tab or by another admin/ });
  await settled(conflict);
  await conflict.getByRole('button', { name: 'Review my edits against the new version' }).click();
  await settled(review(b));
  await expect(b.getByTestId('apply-dialog-conflicts')).toHaveCount(0);
  await expect(review(b)).toContainText('compression');
  await expect(review(b)).not.toContainText('quota_bytes');
  await review(b).getByTestId('apply-dialog-confirm').click();
  await expect(review(b)).toBeHidden();
  expect(await stored(api, name)).toMatchObject({ quota_bytes: 9 * GiB, compression: false });
});
