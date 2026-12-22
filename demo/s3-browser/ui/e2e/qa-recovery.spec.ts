/**
 * QA flow: a backend that answers again clears every sign of the outage on the Objects page, in both interfaces (UX r10-3, r11).
 *
 * The spec starts a MinIO container of its own on a private port, adds it as the backend `minio`, stops it, opens the
 * bucket during the outage, starts the container again, and without a reload expects the listing and no "Unavailable"
 * label within 10 s of the moment MinIO answers. A mock cannot show it: the proxy, the bucket list and the page each
 * hold one part of the state.
 *
 * Needs docker and the proxy of mode qa-s3 (scripts/qa-e2e.sh starts it). Without QA_REGRESSION=1 the spec skips itself.
 */
import { execFileSync } from 'node:child_process';
import { createServer } from 'node:net';
import { S3Client, PutObjectCommand } from '@aws-sdk/client-s3';
import { test, expect, proxy, type Page } from './fixtures';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
// The image of the CI jobs (scripts/check-workflows.sh holds the one digest).
const IMAGE = 'pgsty/silo@sha256:635197cb9f36d01bee221d34d1c7d7960f6a95c48b0b6c01d99cd13bdae51a46';
const BACKEND = 'minio';
const BUCKET = 'qa-recover';
const RECOVERY_MS = 10_000;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'default', timeout: 180_000 });
test.use({ actionTimeout: 15_000 });

const docker = (...args: string[]) => execFileSync('docker', args, { encoding: 'utf8' }).trim();
let container = '';
let endpoint = '';

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address() as { port: number };
      srv.close(() => resolve(port));
    });
  });
}

const minioAnswers = async () => (await fetch(`${endpoint}/minio/health/live`).catch(() => null))?.ok === true;

async function waitMinio(): Promise<number> {
  const start = Date.now();
  while (Date.now() - start < 60_000) {
    if (await minioAnswers()) return Date.now();
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`MinIO did not answer at ${endpoint}`);
}

test.beforeAll(async () => {
  const port = await freePort();
  endpoint = `http://127.0.0.1:${port}`;
  // No --rm: the container is stopped and started again with its data.
  container = docker(
    'run', '-d', '--name', `dgp-qa-recovery-${process.pid}`, '-p', `127.0.0.1:${port}:9000`,
    '-e', 'MINIO_ROOT_USER=minioadmin', '-e', 'MINIO_ROOT_PASSWORD=minioadmin123',
    IMAGE, 'server', '/data',
  );
  await waitMinio();
});

test.afterAll(() => {
  if (container) docker('rm', '-f', container);
});

async function signIn(page: Page, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((choice) => localStorage.setItem('dg-ui', choice), ui);
}

let prepared = false;
/** Once per worker: the backend and a bucket with one object. */
async function prepare(page: Page) {
  if (prepared) return;
  const api = page.context().request;
  const add = await api.post('/_/api/admin/backends', {
    data: { name: BACKEND, type: 's3', endpoint, region: 'us-east-1', force_path_style: true, access_key_id: 'minioadmin', secret_access_key: 'minioadmin123' },
    headers: { Origin: proxy.url },
  });
  expect(add.ok(), await add.text()).toBe(true);
  const made = await api.post('/_/api/admin/buckets', { data: { name: BUCKET, backend_name: BACKEND }, headers: { Origin: proxy.url } });
  expect(made.ok(), await made.text()).toBe(true);
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: 'a.txt', Body: 'a' }));
  prepared = true;
}

for (const ui of ['next', 'classic'] as const) {
  test(`${ui}: after MinIO answers again, the listing shows and no Unavailable label stays within 10 s`, async ({ page }, testInfo) => {
    await signIn(page, ui);
    await prepare(page);
    docker('start', container);
    await waitMinio();
    const api = page.context().request;
    const health = async () =>
      ((await (await api.get('/_/api/admin/backends')).json()).backends as Array<{ name: string; health?: { status: string } }>).find((b) => b.name === BACKEND)?.health?.status;

    await expect.poll(health, { timeout: 30_000 }).toBe('healthy');
    await page.goto(`/_/browse/${BUCKET}/?ui=${ui}`);
    await expect(page.getByText('a.txt')).toBeVisible({ timeout: 30_000 });

    docker('stop', '-t', '0', container);
    await expect.poll(health, { timeout: 30_000 }).toBe('unreachable');
    // The page opens during the outage and shows it.
    await page.reload();
    await expect(page.getByText(/Unavailable|Does Not Answer|unreachable/i).first()).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('a.txt')).toHaveCount(0);

    docker('start', container);
    const answeredAt = await waitMinio();
    // No reload, no click: the page recovers on its own.
    await expect(page.getByText('a.txt')).toBeVisible({ timeout: Math.max(1_000, RECOVERY_MS - (Date.now() - answeredAt)) });
    await expect(page.getByText('Unavailable', { exact: true })).toHaveCount(0);
    await expect(page.getByText(/Does Not Answer|Backend unreachable/i)).toHaveCount(0);
    expect(Date.now() - answeredAt).toBeLessThan(RECOVERY_MS + 1_000);
    await page.screenshot({ path: testInfo.outputPath(`recovered-${ui}.png`) });
    expect(await health()).toBe('healthy');
  });
}

// R12-1, R12-2: an outage is polled at a bounded rate, and every page that shows it follows the recovery within seconds.
const OUTAGE_WINDOW_MS = 60_000;
const SHOWS_DOWN = /Unreachable|Unavailable|does not answer|unreachable/i;

/** Count the requests that a page sends to the proxy (no assets) during `ms`. */
async function countRequests(page: Page, ms: number): Promise<{ total: number; by: string }> {
  const counts = new Map<string, number>();
  const seen = (r: { method(): string; url(): string }) => {
    const u = new URL(r.url());
    if (u.origin !== new URL(proxy.url).origin || /\.(js|css|svg|woff2?|png)$/.test(u.pathname)) return;
    const key = `${r.method()} ${u.pathname.replace('/_/api/admin', '')}`;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  };
  page.on('request', seen);
  await page.waitForTimeout(ms);
  page.off('request', seen);
  const rows = [...counts.entries()].sort((a, b) => b[1] - a[1]);
  return { total: rows.reduce((n, [, c]) => n + c, 0), by: rows.map(([k, c]) => `${k}=${c}`).join(' ') };
}

async function minioHealth(page: Page): Promise<string | undefined> {
  const list = (await (await page.context().request.get('/_/api/admin/backends')).json()).backends as Array<{ name: string; health?: { status: string } }>;
  return list.find((b) => b.name === BACKEND)?.health?.status;
}

for (const ui of ['next', 'classic'] as const) {
  test(`${ui}: an idle tab sends about twice the requests of a healthy one while a backend is down`, async ({ page }) => {
    test.setTimeout(420_000);
    await signIn(page, ui);
    await prepare(page);
    docker('start', container);
    await waitMinio();
    await expect.poll(() => minioHealth(page), { timeout: 30_000 }).toBe('healthy');
    await page.goto(`/_/browse/${BUCKET}/?ui=${ui}`);
    await expect(page.getByText('a.txt')).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(3_000);
    const healthy = await countRequests(page, OUTAGE_WINDOW_MS);

    docker('stop', '-t', '0', container);
    await expect.poll(() => minioHealth(page), { timeout: 30_000 }).toBe('unreachable');
    await page.reload();
    await expect(page.getByText(SHOWS_DOWN).first()).toBeVisible({ timeout: 30_000 });
    // The first seconds of an outage read the lists again a few times; the count starts after them.
    await page.waitForTimeout(15_000);
    const down = await countRequests(page, OUTAGE_WINDOW_MS);
    console.log(`REQUESTS ${ui} healthy=${healthy.total} (${healthy.by}) down=${down.total} (${down.by})`);
    expect(down.total, `down: ${down.by}; healthy: ${healthy.by}`).toBeLessThanOrEqual(healthy.total * 2);

    docker('start', container);
    await waitMinio();
  });

  const pages = ui === 'next' ? ['admin/storage/backends', 'admin/dashboard'] : ['admin/storage/backends'];
  // R13-2: an outage of 75 s outlasts the server's fast recheck window; the page still follows within seconds.
  for (const [path, outageMs] of pages.flatMap((p) => [[p, 0] as const, [p, 75_000] as const])) {
    test(`${ui}: ${path} stops showing the outage within 5 s after the backend answers (outage ${outageMs / 1000 || 'short'} s)`, async ({ page }) => {
      test.setTimeout(240_000 + outageMs);
      await signIn(page, ui);
      await prepare(page);
      docker('start', container);
      await waitMinio();
      await expect.poll(() => minioHealth(page), { timeout: 30_000 }).toBe('healthy');
      await page.goto(`/_/${path}?ui=${ui}`);
      await expect(page.getByText(BACKEND).first()).toBeVisible({ timeout: 30_000 });
      await expect(page.getByText(SHOWS_DOWN)).toHaveCount(0);

      docker('stop', '-t', '0', container);
      // The server finds the outage within 30 s; the page shows it within a step of that.
      await expect(page.getByText(SHOWS_DOWN).first()).toBeVisible({ timeout: 60_000 });

      await page.waitForTimeout(outageMs);
      docker('start', container);
      const answeredAt = await waitMinio();
      await expect.poll(() => minioHealth(page), { timeout: 30_000, intervals: [250] }).toBe('healthy');
      const healthyAt = Date.now();
      console.log(`RECOVERY ${ui} ${path} outage=${outageMs} server=${healthyAt - answeredAt} ms`);
      expect(healthyAt - answeredAt, 'the server health turns healthy within 2.5 s of the answer').toBeLessThan(2_500);
      await expect(page.getByText(SHOWS_DOWN)).toHaveCount(0, { timeout: 5_000 });
      console.log(`RECOVERY ${ui} ${path} outage=${outageMs} page=${Date.now() - answeredAt} ms`);
      expect(Date.now() - answeredAt, 'the page stops showing the outage within 5 s of the answer').toBeLessThan(5_500);
    });
  }
}
