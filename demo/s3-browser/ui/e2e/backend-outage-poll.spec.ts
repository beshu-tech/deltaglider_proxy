// R12-1: an idle page polls a down backend at a bounded rate, however many readers of its health the page has.
import { expect, test, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'outage-poll';
const WINDOW_MS = 60_000;
const SEEN = ['/_/api/admin/backends', '/_/api/admin/buckets'];

/** GET /backends, GET /buckets and the S3 requests of bucket `BUCKET`, the backend `default` down while `down()`. */
async function outage(page: Page, down: () => boolean) {
  await page.route('**/_/api/admin/storage/status', (r) => r.fulfill({ json: { state: 'healthy', largest_file: 1000 } }));
  await page.route('**/_/api/admin/backends', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const res = await route.fetch();
    const body = await res.json();
    for (const b of body.backends) if (b.name === 'default') b.health = down() ? { status: 'unreachable', detail: 'connect refused', probed_at: 1 } : { status: 'healthy', probed_at: 1 };
    await route.fulfill({ response: res, json: body });
  });
  await page.route('**/_/api/admin/buckets', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const res = await route.fetch();
    const body = await res.json();
    for (const b of body.buckets) if (b.name === BUCKET && down()) b.unavailable = 'connect refused';
    await route.fulfill({ response: res, json: body });
  });
  await page.route((url) => url.pathname === `/${BUCKET}` || url.pathname === `/${BUCKET}/`, async (route) => {
    if (!down()) return route.fallback();
    await route.fulfill({ status: 503, contentType: 'application/xml', body: '<Error><Code>ServiceUnavailable</Code></Error>' });
  });
}

/** Count what the page sends to the health and the bucket list while the page clock runs `ms`. */
async function count(page: Page, ms: number): Promise<{ total: number; by: string }> {
  const counts = new Map<string, number>();
  const seen = (r: { method(): string; url(): string }) => {
    const u = new URL(r.url());
    const key = SEEN.includes(u.pathname) ? u.pathname : u.pathname === '/' && u.searchParams.has('x-id') ? `ListBuckets` : u.pathname.startsWith(`/${BUCKET}`) ? `${r.method()} bucket` : '';
    if (key) counts.set(key, (counts.get(key) ?? 0) + 1);
  };
  page.on('request', seen);
  for (let t = 0; t < ms; t += 1_000) {
    await page.clock.runFor(1_000);
    await page.waitForTimeout(40);
  }
  page.off('request', seen);
  const rows = [...counts.entries()].sort((a, b) => b[1] - a[1]);
  return { total: rows.reduce((n, [, c]) => n + c, 0), by: rows.map(([k, c]) => `${k}=${c}`).join(' ') };
}

test('an idle page polls a down backend at most every 4 s, its bucket probe every 30 s and its lists about once a minute', async ({ page, baseURL }) => {
  test.setTimeout(120_000);
  const api = page.context().request;
  expect((await api.put(`${baseURL}/${BUCKET}`)).status()).toBeLessThan(500);
  expect((await api.put(`${baseURL}/${BUCKET}/a.txt`, { data: 'a' })).ok()).toBe(true);
  expect((await api.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } })).ok()).toBe(true);
  let down = false;
  await page.clock.install();
  await outage(page, () => down);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.getByRole('main').getByRole('link', { name: 'a.txt' })).toBeVisible({ timeout: 30_000 });
  const healthy = await count(page, WINDOW_MS);

  down = true;
  await page.clock.runFor(2_000);
  await page.reload();
  await expect(page.getByText(/does not answer|Unavailable/i).first()).toBeVisible({ timeout: 30_000 });
  // The first seconds of an outage read the lists again a few times; the count starts after them.
  await count(page, 15_000);
  const outageCount = await count(page, WINDOW_MS);
  console.log(`REQUESTS healthy=${healthy.total} (${healthy.by}) down=${outageCount.total} (${outageCount.by})`);
  // 15 reads of the health, 2 probes, a few list reads. A page that polled once per second and per reader sent 127.
  expect(outageCount.total, `down: ${outageCount.by}; healthy: ${healthy.by}`).toBeLessThanOrEqual(30);
});
