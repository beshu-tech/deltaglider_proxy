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
